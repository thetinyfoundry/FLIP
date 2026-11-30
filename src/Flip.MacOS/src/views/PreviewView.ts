import { iconSvg } from "../icons";
import { tStrings } from "../i18n";
import { api, escapeHtml, isTauriRuntime, listenEvent } from "../ipc";
import type { FlipSettings, InteractiveMeshData, PreviewSessionPayload } from "../types";

interface CropBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

export async function mountPreviewView(root: HTMLElement): Promise<void> {
  let settings: FlipSettings | null = null;
  let session: PreviewSessionPayload | null = null;
  let blueprintMode = false;
  let turntableGifUrl: string | null = null;
  let statusMsg = "";
  let cropBox: CropBox = { x: 0.1, y: 0.1, w: 0.8, h: 0.8 };
  let activeRatio = "free";
  let copiedHex: string | null = null;
  let contrastFg = "#F3F4F6";
  let contrastBg = "#121318";
  let contrastSyncedSource = "";
  let meshCamera = { yaw: 0.65, pitch: 0.42, zoom: 1.0 };
  let meshBookmark: { yaw: number; pitch: number; zoom: number } | null = null;
  let meshControls: {
    saveOrRecallBookmark: () => boolean;
    hasBookmark: () => boolean;
  } | null = null;
  let meshCleanup: (() => void) | null = null;

  if (isTauriRuntime()) {
    try {
      settings = await api.getSettings();
      session = await api.consumePreviewSession();
    } catch {
      session = null;
    }
  }

  const closePreview = async () => {
    meshCleanup?.();
    meshCleanup = null;
    if (isTauriRuntime()) {
      await api.closePreviewSession().catch(() => {});
    }
  };

  window.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") {
      void closePreview();
      return;
    }
    if (!session) return;
    if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "s") {
      ev.preventDefault();
      if (session.kind === "image") {
        root.querySelector<HTMLButtonElement>("#btn-save-crop")?.click();
      } else if (session.kind === "audio") {
        root.querySelector<HTMLButtonElement>("#btn-save-waveform")?.click();
      } else if (session.kind === "mesh3d") {
        root.querySelector<HTMLButtonElement>("#btn-turntable")?.click();
      }
      return;
    }
    if (session.kind === "mesh3d") {
      if (ev.key === "Tab") {
        ev.preventDefault();
        blueprintMode = !blueprintMode;
        turntableGifUrl = null;
        render();
      } else if ((ev.key === "a" || ev.key === "A") && meshControls) {
        ev.preventDefault();
        const recalled = meshControls.saveOrRecallBookmark();
        const t = tStrings(settings?.language);
        statusMsg = recalled ? t.previewBookmarkRecall : t.previewBookmarkSave;
        const statusPill = root.querySelector<HTMLElement>("#prev-status-pill");
        if (statusPill) {
          statusPill.textContent = statusMsg;
          statusPill.hidden = false;
        }
        const bmBtn = root.querySelector<HTMLButtonElement>("#btn-bookmark");
        if (bmBtn) {
          bmBtn.textContent = meshControls.hasBookmark() ? t.previewBookmarkRecall : t.previewBookmarkSave;
        }
      }
    }
  });

  const render = () => {
    meshCleanup?.();
    meshCleanup = null;

    const t = tStrings(settings?.language);
    if (!session) {
      root.innerHTML = `
        <div class="preview-shell">
          <div class="preview-header">
            <div class="preview-title-wrap">
              <div class="preview-title">FLIP QuickLook</div>
              <div class="preview-meta">${escapeHtml(t.previewLoading)}</div>
            </div>
            <button class="btn btn-sm" id="prev-close">${escapeHtml(t.previewCloseBtn)}</button>
          </div>
          <div class="preview-body">
            <div class="preview-stage" style="color:var(--text-secondary);">
              ${escapeHtml(t.previewLoading)}
            </div>
          </div>
          <div class="preview-footer"></div>
        </div>
      `;
      root.querySelector("#prev-close")?.addEventListener("click", () => void closePreview());
      return;
    }

    const s = session;
    if (s.kind === "image" && contrastSyncedSource !== s.sourcePath) {
      contrastSyncedSource = s.sourcePath;
      if (s.hexColors.length >= 2) {
        contrastFg = s.hexColors[0];
        contrastBg = s.hexColors[s.hexColors.length - 1];
      } else if (s.hexColors.length === 1) {
        contrastFg = s.hexColors[0];
        contrastBg = "#FFFFFF";
      }
    }
    let bodyHtml = "";
    let footerToolsHtml = "";

    if (s.kind === "mesh3d") {
      bodyHtml = `
        <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;">
          <span class="pill pill-accent">${escapeHtml(t.previewMeshHint)}</span>
          <div style="display:flex;gap:8px;flex-wrap:wrap;">
            <button class="btn btn-sm" id="btn-bookmark">
              ${escapeHtml(meshControls?.hasBookmark() ? t.previewBookmarkRecall : t.previewBookmarkSave)}
            </button>
            <button class="btn btn-sm ${blueprintMode ? "btn-accent" : ""}" id="btn-blueprint">
              ${iconSvg("cube", 14)} ${escapeHtml(t.previewBlueprintToggle)}
            </button>
            <button class="btn btn-sm" id="btn-turntable">
              ${iconSvg("rotate", 14)} ${escapeHtml(t.previewTurntableBtn)}
            </button>
          </div>
        </div>
        <div class="preview-stage" id="mesh-stage">
          ${
            blueprintMode && s.blueprintImageDataUrl
              ? `<img src="${s.blueprintImageDataUrl}" alt="3D Blueprint" />`
              : turntableGifUrl
                ? `<img src="${turntableGifUrl}" alt="360 Turntable GIF" />`
                : `<canvas id="mesh-canvas" width="840" height="440"></canvas>`
          }
        </div>
      `;
      footerToolsHtml = `
        <div style="display:flex;gap:6px;">
          <button class="btn btn-sm" data-quick-ext="obj">OBJ</button>
          <button class="btn btn-sm" data-quick-ext="stl">STL</button>
          <button class="btn btn-sm" data-quick-ext="glb">GLB</button>
          <button class="btn btn-sm" data-quick-ext="png">PNG Blueprint</button>
        </div>
      `;
    } else if (s.kind === "image") {
      const ratioVal = contrastRatio(contrastFg, contrastBg);
      const wcagGrade =
        ratioVal >= 7 ? "AAA" : ratioVal >= 4.5 ? "AA" : ratioVal >= 3 ? "AA Large" : "Fail";
      const paletteHtml = s.hexColors.length
        ? `
        <div class="palette-strip">
          <span style="font-size:11.5px;color:var(--text-secondary);">${escapeHtml(t.previewPaletteHint)}:</span>
          ${s.hexColors
            .map(
              (hex) => `
              <button class="swatch-btn" data-hex="${escapeHtml(hex)}">
                <span class="swatch-dot" style="background:${escapeHtml(hex)}"></span>
                <span>${escapeHtml(hex)}${copiedHex === hex ? " ✓" : ""}</span>
              </button>`,
            )
            .join("")}
          <div class="contrast-checker" title="${escapeHtml(t.previewContrastLabel)}">
            <span class="contrast-aa" style="background:${escapeHtml(contrastBg)};color:${escapeHtml(contrastFg)};">Aa</span>
            <select class="select contrast-sel" id="sel-contrast-fg" aria-label="Foreground HEX">
              ${[...new Set([contrastFg, ...s.hexColors, "#FFFFFF", "#121318"])]
                .map((h) => `<option value="${escapeHtml(h)}" ${h === contrastFg ? "selected" : ""}>FG ${escapeHtml(h)}</option>`)
                .join("")}
            </select>
            <button class="btn btn-sm" id="btn-swap-contrast" title="Swap FG/BG">⇄</button>
            <select class="select contrast-sel" id="sel-contrast-bg" aria-label="Background HEX">
              ${[...new Set([contrastBg, ...s.hexColors, "#121318", "#FFFFFF"])]
                .map((h) => `<option value="${escapeHtml(h)}" ${h === contrastBg ? "selected" : ""}>BG ${escapeHtml(h)}</option>`)
                .join("")}
            </select>
            <span class="pill ${ratioVal >= 4.5 ? "pill-ok" : ""}">${ratioVal.toFixed(2)}:1 · ${wcagGrade}</span>
          </div>
        </div>`
        : "";

      bodyHtml = `
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap;">
          <div style="display:flex;gap:6px;flex-wrap:wrap;" id="crop-ratios">
            ${["free", "1:1", "16:9", "4:3", "9:16", "9:16 blur"]
              .map(
                (r) =>
                  `<button class="btn btn-sm ${activeRatio === r ? "btn-accent" : ""}" data-ratio="${r}">${escapeHtml(r.toUpperCase())}</button>`,
              )
              .join("")}
          </div>
          <div style="display:flex;gap:6px;">
            <button class="btn btn-sm" id="btn-save-crop">${iconSvg("crop", 14)} ${escapeHtml(
              activeRatio === "free" ? t.previewSaveCropBtn : t.previewApplyRatioBtn,
            )}</button>
            <button class="btn btn-sm" data-preview-tool="rotate" data-angle="90">${iconSvg("rotate", 14)} 90°</button>
            <button class="btn btn-sm" data-preview-tool="remove_bg">${iconSvg("scissors", 14)} No BG</button>
            <button class="btn btn-sm" data-preview-tool="ocr">${iconSvg("text", 14)} OCR</button>
            <button class="btn btn-sm" data-preview-tool="redact">${iconSvg("eye-off", 14)} Redact</button>
          </div>
        </div>
        <div class="preview-stage" id="img-stage">
          ${
            s.primaryImageDataUrl
              ? `<div class="crop-overlay-wrap" id="crop-wrap">
                  <img id="preview-img" src="${s.primaryImageDataUrl}" alt="${escapeHtml(s.title)}" draggable="false" />
                  <div class="crop-box" id="crop-box"></div>
                </div>`
              : `<span style="color:var(--text-secondary)">${escapeHtml(s.metadata)}</span>`
          }
        </div>
        ${paletteHtml}
      `;
    } else if (s.kind === "audio") {
      bodyHtml = `
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
          <span class="pill pill-accent">${escapeHtml(s.metadata)}</span>
          <button class="btn btn-sm btn-accent" id="btn-save-waveform">
            ${iconSvg("waveform", 14)} ${escapeHtml(t.previewSaveWaveformBtn)}
          </button>
        </div>
        <div class="preview-stage" style="flex-direction:column;gap:16px;padding:18px;">
          <canvas id="wave-canvas" width="840" height="260"></canvas>
          ${s.audioDataUrl ? `<audio controls src="${s.audioDataUrl}" style="width:100%;max-width:680px;"></audio>` : ""}
        </div>
      `;
    } else if (s.kind === "pdf") {
      bodyHtml = `
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
          <span class="pill pill-accent">${escapeHtml(s.metadata)}</span>
          <div style="display:flex;gap:6px;">
            <button class="btn btn-sm" data-preview-tool="ocr">${iconSvg("text", 14)} OCR TXT</button>
            <button class="btn btn-sm" data-preview-tool="clean_meta">${iconSvg("shield", 14)} Clean</button>
          </div>
        </div>
        <div class="preview-stage">
          ${
            s.primaryImageDataUrl
              ? `<img src="${s.primaryImageDataUrl}" alt="PDF preview" />`
              : `<span style="color:var(--text-secondary)">${escapeHtml(s.metadata)}</span>`
          }
        </div>
      `;
    } else if (s.kind === "table") {
      const headers = s.tableRows[0] ?? [];
      const rows = s.tableRows.slice(1, 120);
      bodyHtml = `
        <div class="preview-stage" style="align-items:stretch;justify-content:flex-start;overflow:auto;">
          <table class="preview-table">
            <thead>
              <tr>${headers.map((h) => `<th>${escapeHtml(h)}</th>`).join("")}</tr>
            </thead>
            <tbody>
              ${rows
                .map((r) => `<tr>${r.map((c) => `<td>${escapeHtml(c)}</td>`).join("")}</tr>`)
                .join("")}
            </tbody>
          </table>
        </div>
      `;
    } else if (s.kind === "archive") {
      bodyHtml = `
        <div class="preview-stage" style="align-items:stretch;justify-content:flex-start;overflow:auto;">
          <pre class="preview-text">${escapeHtml(s.archiveEntries.join("\n"))}</pre>
        </div>
      `;
    } else {
      bodyHtml = `
        <div class="preview-stage" style="align-items:stretch;justify-content:flex-start;overflow:auto;">
          <pre class="preview-text">${escapeHtml(s.textContent ?? s.metadata)}</pre>
        </div>
      `;
    }

    root.innerHTML = `
      <div class="preview-shell">
        <div class="preview-header">
          <div class="preview-title-wrap">
            <div class="preview-title">${escapeHtml(s.title)}</div>
            <div class="preview-meta">${escapeHtml(s.metadata)} · ${s.generationMs}${t.previewMsSuffix}</div>
          </div>
          <div style="display:flex;gap:8px;align-items:center;">
            <span class="pill pill-ok" id="prev-status-pill" ${statusMsg ? "" : "hidden"}>${escapeHtml(statusMsg)}</span>
            <button class="btn btn-sm" id="prev-close">${escapeHtml(t.previewCloseBtn)}</button>
          </div>
        </div>
        <div class="preview-body">${bodyHtml}</div>
        <div class="preview-footer">
          <div style="display:flex;gap:8px;">
            <button class="btn btn-sm" id="prev-reveal">${iconSvg("folder", 14)} ${escapeHtml(t.previewRevealBtn)}</button>
            <button class="btn btn-sm btn-accent" id="prev-wheel">${iconSvg("wheel", 14)} FLIP Wheel</button>
          </div>
          ${footerToolsHtml}
        </div>
      </div>
    `;

    root.querySelector("#prev-close")?.addEventListener("click", () => void closePreview());
    root.querySelector("#prev-reveal")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.revealInFinder([s.sourcePath]);
    });
    root.querySelector("#prev-wheel")?.addEventListener("click", () => {
      if (isTauriRuntime()) void api.openWindow("wheel", undefined, [s.sourcePath]);
    });

    if (s.kind === "mesh3d") {
      root.querySelector("#btn-blueprint")?.addEventListener("click", () => {
        blueprintMode = !blueprintMode;
        turntableGifUrl = null;
        render();
      });
      root.querySelector("#btn-bookmark")?.addEventListener("click", () => {
        if (!meshControls) return;
        const recalled = meshControls.saveOrRecallBookmark();
        statusMsg = recalled ? t.previewBookmarkRecall : t.previewBookmarkSave;
        render();
      });
      root.querySelector("#btn-turntable")?.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        statusMsg = "...";
        render();
        try {
          turntableGifUrl = await api.generatePreviewTurntable(s.sourcePath);
          blueprintMode = false;
          statusMsg = t.previewTurntableReady;
        } catch (e) {
          statusMsg = String(e);
        }
        render();
      });
      root.querySelectorAll<HTMLButtonElement>("[data-quick-ext]").forEach((btn) => {
        btn.addEventListener("click", async () => {
          const ext = btn.dataset.quickExt ?? "obj";
          if (!isTauriRuntime()) return;
          statusMsg = "...";
          render();
          const res = await api.executeConversion({
            files: [s.sourcePath],
            targetSpec: ext,
          });
          statusMsg = res.success ? `${ext.toUpperCase()} ✓` : (res.error ?? "Failed");
          render();
        });
      });

      const canvas = root.querySelector<HTMLCanvasElement>("#mesh-canvas");
      if (canvas && s.interactiveMesh) {
        const renderer = attachMeshRenderer(
          canvas,
          s.interactiveMesh,
          meshCamera,
          () => meshBookmark,
          (next) => {
            meshBookmark = next;
          },
        );
        meshCleanup = renderer.cleanup;
        meshControls = {
          saveOrRecallBookmark: renderer.saveOrRecallBookmark,
          hasBookmark: () => meshBookmark !== null,
        };
      } else {
        meshControls = null;
      }
    }

    if (s.kind === "image") {
      const wrap = root.querySelector<HTMLElement>("#crop-wrap");
      const boxEl = root.querySelector<HTMLElement>("#crop-box");
      const syncCropDom = () => {
        if (!boxEl) return;
        boxEl.style.left = `${(cropBox.x * 100).toFixed(2)}%`;
        boxEl.style.top = `${(cropBox.y * 100).toFixed(2)}%`;
        boxEl.style.width = `${(cropBox.w * 100).toFixed(2)}%`;
        boxEl.style.height = `${(cropBox.h * 100).toFixed(2)}%`;
      };
      syncCropDom();

      if (wrap) {
        let dragAnchor: { x: number; y: number } | null = null;
        wrap.addEventListener("pointerdown", (ev) => {
          const r = wrap.getBoundingClientRect();
          if (r.width <= 0 || r.height <= 0) return;
          activeRatio = "free";
          const nx = Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width));
          const ny = Math.max(0, Math.min(1, (ev.clientY - r.top) / r.height));
          dragAnchor = { x: nx, y: ny };
          cropBox = { x: nx, y: ny, w: 0.02, h: 0.02 };
          syncCropDom();
          wrap.setPointerCapture(ev.pointerId);
        });
        wrap.addEventListener("pointermove", (ev) => {
          if (!dragAnchor) return;
          const r = wrap.getBoundingClientRect();
          const nx = Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width));
          const ny = Math.max(0, Math.min(1, (ev.clientY - r.top) / r.height));
          const x = Math.min(dragAnchor.x, nx);
          const y = Math.min(dragAnchor.y, ny);
          cropBox = {
            x,
            y,
            w: Math.max(0.02, Math.abs(nx - dragAnchor.x)),
            h: Math.max(0.02, Math.abs(ny - dragAnchor.y)),
          };
          syncCropDom();
        });
        wrap.addEventListener("pointerup", () => {
          dragAnchor = null;
        });
      }

      root.querySelectorAll<HTMLButtonElement>("[data-ratio]").forEach((btn) => {
        btn.addEventListener("click", () => {
          activeRatio = btn.dataset.ratio ?? "free";
          if (activeRatio === "free") {
            cropBox = { x: 0.1, y: 0.1, w: 0.8, h: 0.8 };
          }
          render();
        });
      });

      root.querySelector("#btn-save-crop")?.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        const params =
          activeRatio === "free"
            ? {
                ratio: "free",
                crop_x: cropBox.x,
                crop_y: cropBox.y,
                crop_w: cropBox.w,
                crop_h: cropBox.h,
              }
            : { ratio: activeRatio };
        const res = await api.saveCropOrToolFromPreview(s.sourcePath, "crop", params);
        statusMsg = res.summaryMessage;
        if (res.outputPaths.length > 0) {
          void api.revealInFinder(res.outputPaths);
        }
        render();
      });

      root.querySelectorAll<HTMLButtonElement>("[data-hex]").forEach((btn) => {
        btn.addEventListener("click", async () => {
          const hex = btn.dataset.hex ?? "";
          try {
            await navigator.clipboard.writeText(hex);
            copiedHex = hex;
            render();
          } catch {
            // fallback ignored
          }
        });
      });

      root.querySelector<HTMLSelectElement>("#sel-contrast-fg")?.addEventListener("change", (ev) => {
        contrastFg = (ev.target as HTMLSelectElement).value;
        render();
      });
      root.querySelector<HTMLSelectElement>("#sel-contrast-bg")?.addEventListener("change", (ev) => {
        contrastBg = (ev.target as HTMLSelectElement).value;
        render();
      });
      root.querySelector("#btn-swap-contrast")?.addEventListener("click", () => {
        const tmp = contrastFg;
        contrastFg = contrastBg;
        contrastBg = tmp;
        render();
      });
    }

    if (s.kind === "audio") {
      const waveCanvas = root.querySelector<HTMLCanvasElement>("#wave-canvas");
      if (waveCanvas) {
        drawWaveformCanvas(waveCanvas, s.waveformPeaks);
      }
      root.querySelector("#btn-save-waveform")?.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        const res = await api.saveCropOrToolFromPreview(s.sourcePath, "waveform", {});
        statusMsg = res.summaryMessage;
        if (res.outputPaths.length > 0) {
          void api.revealInFinder(res.outputPaths);
        }
        render();
      });
    }

    root.querySelectorAll<HTMLButtonElement>("[data-preview-tool]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!isTauriRuntime()) return;
        const toolId = btn.dataset.previewTool ?? "";
        const params = btn.dataset.angle ? { angle: btn.dataset.angle } : {};
        const res = await api.saveCropOrToolFromPreview(s.sourcePath, toolId, params);
        statusMsg = res.summaryMessage;
        if (res.outputPaths.length > 0) {
          void api.revealInFinder(res.outputPaths);
        }
        render();
      });
    });
  };

  render();

  await listenEvent<PreviewSessionPayload>("preview:session", (next) => {
    session = next;
    blueprintMode = false;
    turntableGifUrl = null;
    statusMsg = "";
    cropBox = { x: 0.1, y: 0.1, w: 0.8, h: 0.8 };
    contrastSyncedSource = "";
    meshCamera = { yaw: 0.65, pitch: 0.42, zoom: 1.0 };
    meshBookmark = null;
    meshControls = null;
    render();
  });
}

function drawWaveformCanvas(canvas: HTMLCanvasElement, peaks: number[]): void {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const w = canvas.width;
  const h = canvas.height;
  ctx.clearRect(0, 0, w, h);

  const list = peaks.length > 0 ? peaks : [0.25, 0.55, 0.8, 0.45, 0.7, 0.35];
  const slotW = w / list.length;
  const barW = Math.max(4, slotW * 0.62);
  const midY = h / 2;

  const grad = ctx.createLinearGradient(0, 0, 0, h);
  grad.addColorStop(0, "#ffb347");
  grad.addColorStop(0.5, "#ff7a18");
  grad.addColorStop(1, "#ffb347");
  ctx.fillStyle = grad;

  list.forEach((pk, idx) => {
    const halfH = Math.max(6, pk * (h * 0.44));
    const x = idx * slotW + (slotW - barW) / 2;
    const radius = Math.min(barW / 2, 4);
    ctx.beginPath();
    ctx.roundRect(x, midY - halfH, barW, halfH * 2, radius);
    ctx.fill();
  });
}

export function contrastRatio(fgHex: string, bgHex: string): number {
  const lum = (hex: string): number => {
    const clean = hex.trim().replace(/^#/, "");
    const full =
      clean.length === 3
        ? clean
            .split("")
            .map((c) => c + c)
            .join("")
        : clean.slice(0, 6);
    if (!/^[0-9a-fA-F]{6}$/.test(full)) return 0;
    const ch = [0, 2, 4].map((i) => {
      const srgb = parseInt(full.slice(i, i + 2), 16) / 255;
      return srgb <= 0.03928 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
  };
  const l1 = lum(fgHex);
  const l2 = lum(bgHex);
  const bright = Math.max(l1, l2);
  const dark = Math.min(l1, l2);
  return (bright + 0.05) / (dark + 0.05);
}

interface MeshRendererHandle {
  cleanup: () => void;
  saveOrRecallBookmark: () => boolean;
}

function attachMeshRenderer(
  canvas: HTMLCanvasElement,
  mesh: InteractiveMeshData,
  camera: { yaw: number; pitch: number; zoom: number },
  getBookmark: () => { yaw: number; pitch: number; zoom: number } | null,
  setBookmark: (next: { yaw: number; pitch: number; zoom: number } | null) => void,
): MeshRendererHandle {
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    return {
      cleanup: () => {},
      saveOrRecallBookmark: () => false,
    };
  }

  let dragging = false;
  let lastX = 0;
  let lastY = 0;
  let rafId = 0;

  // Subsample faces cleanly when mesh is very dense to maintain smooth 60fps Canvas orbit
  const triCount = Math.floor(mesh.indices.length / 3);
  const stride = Math.max(1, Math.floor(triCount / 8500));

  const draw = () => {
    const w = canvas.width;
    const h = canvas.height;
    ctx.fillStyle = "#0d0e13";
    ctx.fillRect(0, 0, w, h);

    // Subtle ground grid
    ctx.strokeStyle = "rgba(255,255,255,0.04)";
    ctx.lineWidth = 1;
    for (let i = -5; i <= 5; i++) {
      ctx.beginPath();
      ctx.moveTo(w * 0.5 + i * 48, h * 0.15);
      ctx.lineTo(w * 0.5 + i * 48, h * 0.85);
      ctx.stroke();
    }

    const cy = Math.cos(camera.yaw);
    const sy = Math.sin(camera.yaw);
    const cp = Math.cos(camera.pitch);
    const sp = Math.sin(camera.pitch);
    const scale = Math.min(w, h) * 0.34 * camera.zoom;

    const proj = (vx: number, vy: number, vz: number) => {
      const rx = vx * cy + vz * sy;
      const rz0 = -vx * sy + vz * cy;
      const ry = vy * cp - rz0 * sp;
      const rz = vy * sp + rz0 * cp;
      const depth = Math.max(0.45, 3.2 - rz * 0.45);
      const persp = 2.6 / depth;
      return {
        sx: w * 0.5 + rx * scale * persp,
        sy: h * 0.5 - ry * scale * persp,
        z: rz,
      };
    };

    const sorted: {
      ax: number;
      ay: number;
      bx: number;
      by: number;
      cx: number;
      cy: number;
      z: number;
      shade: number;
    }[] = [];

    const pos = mesh.positions;
    const idx = mesh.indices;
    for (let t = 0; t < triCount; t += stride) {
      const i0 = idx[t * 3] * 3;
      const i1 = idx[t * 3 + 1] * 3;
      const i2 = idx[t * 3 + 2] * 3;
      if (i2 + 2 >= pos.length) continue;

      const p0 = proj(pos[i0], pos[i0 + 1], pos[i0 + 2]);
      const p1 = proj(pos[i1], pos[i1 + 1], pos[i1 + 2]);
      const p2 = proj(pos[i2], pos[i2 + 1], pos[i2 + 2]);

      const ux = pos[i1] - pos[i0];
      const uy = pos[i1 + 1] - pos[i0 + 1];
      const uz = pos[i1 + 2] - pos[i0 + 2];
      const vx = pos[i2] - pos[i0];
      const vy = pos[i2 + 1] - pos[i0 + 1];
      const vz = pos[i2 + 2] - pos[i0 + 2];
      const nx = uy * vz - uz * vy;
      const ny = uz * vx - ux * vz;
      const nz = ux * vy - uy * vx;

      const rx = nx * cy + nz * sy;
      const rz0 = -nx * sy + nz * cy;
      const ry = ny * cp - rz0 * sp;
      const rz = ny * sp + rz0 * cp;
      const nLen = Math.hypot(rx, ry, rz) || 1;
      const dot = Math.abs((rx * 0.35 + ry * 0.55 + rz * 0.75) / nLen);

      sorted.push({
        ax: p0.sx,
        ay: p0.sy,
        bx: p1.sx,
        by: p1.sy,
        cx: p2.sx,
        cy: p2.sy,
        z: (p0.z + p1.z + p2.z) / 3,
        shade: 0.25 + 0.72 * dot,
      });
    }

    sorted.sort((a, b) => a.z - b.z);
    for (const tri of sorted) {
      const r = Math.round(52 + 203 * tri.shade * 0.65);
      const g = Math.round(58 + 135 * tri.shade * 0.65);
      const b = Math.round(72 + 40 * tri.shade);
      ctx.fillStyle = `rgb(${r},${g},${b})`;
      ctx.strokeStyle = "rgba(255, 122, 24, 0.22)";
      ctx.lineWidth = 0.6;
      ctx.beginPath();
      ctx.moveTo(tri.ax, tri.ay);
      ctx.lineTo(tri.bx, tri.by);
      ctx.lineTo(tri.cx, tri.cy);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
    }
  };

  draw();

  const onDown = (ev: PointerEvent) => {
    dragging = true;
    lastX = ev.clientX;
    lastY = ev.clientY;
    canvas.setPointerCapture(ev.pointerId);
  };
  const onMove = (ev: PointerEvent) => {
    if (!dragging) return;
    camera.yaw += (ev.clientX - lastX) * 0.01;
    camera.pitch = Math.max(-1.45, Math.min(1.45, camera.pitch + (ev.clientY - lastY) * 0.01));
    lastX = ev.clientX;
    lastY = ev.clientY;
    cancelAnimationFrame(rafId);
    rafId = requestAnimationFrame(draw);
  };
  const onUp = () => {
    dragging = false;
  };
  const onWheel = (ev: WheelEvent) => {
    ev.preventDefault();
    camera.zoom = Math.max(0.45, Math.min(3.5, camera.zoom * (ev.deltaY > 0 ? 0.92 : 1.08)));
    cancelAnimationFrame(rafId);
    rafId = requestAnimationFrame(draw);
  };

  canvas.addEventListener("pointerdown", onDown);
  canvas.addEventListener("pointermove", onMove);
  canvas.addEventListener("pointerup", onUp);
  canvas.addEventListener("wheel", onWheel, { passive: false });

  return {
    cleanup: () => {
      cancelAnimationFrame(rafId);
      canvas.removeEventListener("pointerdown", onDown);
      canvas.removeEventListener("pointermove", onMove);
      canvas.removeEventListener("pointerup", onUp);
      canvas.removeEventListener("wheel", onWheel);
    },
    saveOrRecallBookmark: () => {
      const bm = getBookmark();
      if (
        bm &&
        (Math.abs(bm.yaw - camera.yaw) > 0.02 ||
          Math.abs(bm.pitch - camera.pitch) > 0.02 ||
          Math.abs(bm.zoom - camera.zoom) > 0.02)
      ) {
        camera.yaw = bm.yaw;
        camera.pitch = bm.pitch;
        camera.zoom = bm.zoom;
        cancelAnimationFrame(rafId);
        rafId = requestAnimationFrame(draw);
        return true;
      }
      setBookmark({ yaw: camera.yaw, pitch: camera.pitch, zoom: camera.zoom });
      return false;
    },
  };
}
