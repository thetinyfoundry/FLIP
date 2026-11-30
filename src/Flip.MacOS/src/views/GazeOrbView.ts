import { GazeDwellTracker } from "../gazeDwell";
import { tStrings } from "../i18n";
import { api, isTauriRuntime, listenEvent } from "../ipc";
import type { FlipSettings } from "../types";

export async function mountGazeOrbView(root: HTMLElement): Promise<void> {
  let settings: FlipSettings | null = null;
  if (isTauriRuntime()) {
    try {
      settings = await api.getSettings();
    } catch {
      settings = null;
    }
  }
  let t = tStrings(settings?.language);

  root.innerHTML = `
    <div class="gaze-orb-wrap" id="gaze-orb" title="${t.gazeReady}">
      <svg class="gaze-orb-svg" viewBox="0 0 84 84" aria-label="FLIP Gaze Orb">
        <circle cx="42" cy="42" r="34" fill="rgba(20, 22, 29, 0.94)" stroke="#2e3240" stroke-width="2" />
        <circle
          id="gaze-ring"
          cx="42"
          cy="42"
          r="30"
          fill="none"
          stroke="#ff7a18"
          stroke-width="4"
          stroke-linecap="round"
          stroke-dasharray="${(2 * Math.PI * 30).toFixed(2)}"
          stroke-dashoffset="${(2 * Math.PI * 30).toFixed(2)}"
          transform="rotate(-90 42 42)"
        />
        <circle cx="42" cy="42" r="14" fill="rgba(255, 122, 24, 0.16)" stroke="#ff7a18" stroke-width="1.8" />
        <text x="42" y="42.5" text-anchor="middle" dominant-baseline="central" fill="#f3f4f6" font-size="11" font-weight="800">FLIP</text>
      </svg>
    </div>
  `;

  const orb = root.querySelector<HTMLElement>("#gaze-orb");
  const ring = root.querySelector<SVGCircleElement>("#gaze-ring");
  if (!orb || !ring) return;

  const circumference = 2 * Math.PI * 30;
  const setRingProgress = (progress: number) => {
    const clamped = Math.max(0, Math.min(1, progress));
    ring.style.strokeDashoffset = (circumference * (1 - clamped)).toFixed(2);
  };

  let dragging = false;
  let dragStartScreenX = 0;
  let dragStartScreenY = 0;
  let dragStartWinX = window.screenX || 40;
  let dragStartWinY = window.screenY || 80;
  let movedWhileDown = false;

  const tracker = new GazeDwellTracker({
    dwellMs: settings?.gazeDwellMs ?? 1000,
    onProgress: (_target, progress) => {
      setRingProgress(progress);
    },
    onActivate: () => {
      setRingProgress(0);
      if (isTauriRuntime()) {
        void api.openGazeWheel().catch(() => {});
      }
    },
  });

  orb.addEventListener("pointerenter", (ev) => {
    if (!dragging) {
      tracker.pointerMove("orb", ev.clientX, ev.clientY);
    }
  });

  orb.addEventListener("pointermove", (ev) => {
    if (dragging) {
      const dx = ev.screenX - dragStartScreenX;
      const dy = ev.screenY - dragStartScreenY;
      if (Math.hypot(dx, dy) > 4) {
        movedWhileDown = true;
        if (isTauriRuntime()) {
          void api.moveGazeWindow(Math.round(dragStartWinX + dx), Math.round(dragStartWinY + dy));
        }
      }
      return;
    }
    tracker.pointerMove("orb", ev.clientX, ev.clientY);
  });

  orb.addEventListener("pointerleave", () => {
    if (!dragging) {
      tracker.reset();
    }
  });

  orb.addEventListener("pointerdown", (ev) => {
    if (ev.button !== 0) return;
    dragging = true;
    movedWhileDown = false;
    dragStartScreenX = ev.screenX;
    dragStartScreenY = ev.screenY;
    dragStartWinX = window.screenX || 40;
    dragStartWinY = window.screenY || 80;
    tracker.reset();
    orb.setPointerCapture(ev.pointerId);
  });

  orb.addEventListener("pointerup", (ev) => {
    if (!dragging) return;
    dragging = false;
    try {
      orb.releasePointerCapture(ev.pointerId);
    } catch {
      // ignore if already released
    }
    if (!movedWhileDown && isTauriRuntime()) {
      void api.openGazeWheel().catch(() => {});
    }
  });

  await listenEvent<{ dwellMs: number }>("gaze:config", (cfg) => {
    tracker.setDwellMs(cfg.dwellMs);
  });

  await listenEvent<FlipSettings>("settings:changed", (next) => {
    tracker.setDwellMs(next.gazeDwellMs);
    t = tStrings(next.language);
    orb.title = t.gazeReady;
  });
}
