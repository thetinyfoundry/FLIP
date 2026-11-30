import { iconSvg } from "../icons";
import { tStrings } from "../i18n";
import { api, escapeHtml, isTauriRuntime, listenEvent } from "../ipc";
import type { FlipSettings, PermissionsStatus, QuickActionsStatus } from "../types";

export async function mountWelcomeView(root: HTMLElement): Promise<void> {
  let settings: FlipSettings | null = null;
  let perms: PermissionsStatus | null = null;
  let qa: QuickActionsStatus | null = null;
  let step = 0;
  let manualRefreshing = false;
  let permPollInFlight = false;
  let pollTimer: number | null = null;

  const permSnapshot = (p: PermissionsStatus | null, q: QuickActionsStatus | null): string =>
    `${Boolean(p?.accessibility)}:${p?.automationFinder ?? ""}:${Boolean(p?.inputMonitoring)}:${Boolean(q?.convertInstalled)}`;

  const refreshState = async () => {
    if (!isTauriRuntime()) return;
    const [sRes, pRes, qRes] = await Promise.allSettled([
      api.getSettings(),
      api.getPermissionsStatus(),
      api.getQuickActionsStatus(),
    ]);
    if (sRes.status === "fulfilled") settings = sRes.value;
    if (pRes.status === "fulfilled") perms = pRes.value;
    if (qRes.status === "fulfilled") qa = qRes.value;
  };

  await refreshState();

  const isOnLastStep = () => step === tStrings(settings?.language).welcomeSteps.length - 1;

  const stopPolling = () => {
    if (pollTimer !== null) {
      window.clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  const refreshPermissionsAndQa = async (manual: boolean) => {
    if (!isTauriRuntime()) return;
    if (manual) {
      if (manualRefreshing) return;
      manualRefreshing = true;
      render();
      try {
        const minDelay = new Promise<void>((resolve) => setTimeout(resolve, 220));
        const [results] = await Promise.all([
          Promise.allSettled([api.getPermissionsStatus(), api.getQuickActionsStatus()]),
          minDelay,
        ]);
        const [pRes, qRes] = results;
        if (pRes.status === "fulfilled") perms = pRes.value;
        if (qRes.status === "fulfilled") qa = qRes.value;
      } finally {
        manualRefreshing = false;
        render();
      }
      return;
    }

    if (permPollInFlight) return;
    permPollInFlight = true;
    try {
      const before = permSnapshot(perms, qa);
      const [pRes, qRes] = await Promise.allSettled([
        api.getPermissionsStatus(),
        api.getQuickActionsStatus(),
      ]);
      if (pRes.status === "fulfilled") perms = pRes.value;
      if (qRes.status === "fulfilled") qa = qRes.value;
      if (permSnapshot(perms, qa) !== before) {
        render();
      }
    } finally {
      permPollInFlight = false;
    }
  };

  const syncPolling = () => {
    if (isOnLastStep()) {
      if (pollTimer === null) {
        pollTimer = window.setInterval(() => {
          if (document.visibilityState === "visible") {
            void refreshPermissionsAndQa(false);
          }
        }, 1500);
      }
    } else {
      stopPolling();
    }
  };

  const onWindowFocus = () => {
    if (isOnLastStep()) {
      void refreshPermissionsAndQa(false);
    }
  };

  const onVisibilityChange = () => {
    if (document.visibilityState === "visible" && isOnLastStep()) {
      void refreshPermissionsAndQa(false);
    }
  };

  window.addEventListener("focus", onWindowFocus);
  document.addEventListener("visibilitychange", onVisibilityChange);

  const finishTour = async (openHub: boolean) => {
    stopPolling();
    window.removeEventListener("focus", onWindowFocus);
    document.removeEventListener("visibilitychange", onVisibilityChange);
    if (isTauriRuntime()) {
      if (settings) {
        try {
          await api.saveSettings({ ...settings, hasCompletedFirstRunTour: true });
        } catch {
          // ignore if validation fails on mock
        }
      }
      if (openHub) {
        await api.openWindow("hub", "wheel");
      }
      try {
        const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
        await getCurrentWebviewWindow().hide();
      } catch {
        // ignore outside Tauri window
      }
    }
  };

  const render = () => {
    const t = tStrings(settings?.language);
    const steps = t.welcomeSteps;
    const cur = steps[step];
    const isLast = step === steps.length - 1;
    syncPolling();

    const axOk = Boolean(perms?.accessibility);
    const inputOk = Boolean(perms?.inputMonitoring);
    const fullAxOk = axOk && inputOk;
    const axPermKind = fullAxOk
      ? "open_accessibility"
      : axOk && !inputOk
        ? "open_input_monitoring"
        : "accessibility_prompt";
    const axBtnClass = fullAxOk ? "btn-ghost" : "btn-accent";
    const axBtnLabel = fullAxOk
      ? iconSvg("check", 14)
      : axOk && !inputOk
        ? escapeHtml(t.permOpenInputBtn)
        : escapeHtml(t.permGrantBtn);
    const axSubText = fullAxOk
      ? t.permGranted
      : axOk
        ? t.permAxOnlyHint
        : t.permNeeded;

    const permRowsHtml = isLast
      ? `
      <div class="welcome-perm-bar">
        <div class="welcome-perm-meta">
          <span class="pill ${fullAxOk ? "pill-ok" : "pill-warn"}">
            ${escapeHtml(fullAxOk ? t.permFullActive : axOk ? t.permAxOnlyHint : t.permNeeded)}
          </span>
          <span class="welcome-perm-hint">${escapeHtml(t.permAutoLiveHint)}</span>
        </div>
        <button
          class="btn btn-sm btn-ghost welcome-refresh-btn"
          id="welcome-refresh-perms"
          ${manualRefreshing ? "disabled" : ""}
        >
          <span class="${manualRefreshing ? "icon-spin" : ""}" style="display:inline-flex;align-items:center;">${iconSvg("refresh", 13)}</span>
          <span>${escapeHtml(manualRefreshing ? t.permChecking : t.permRefreshBtn)}</span>
        </button>
      </div>
      <div class="grid-2" style="margin-top:8px;">
        <div class="list-item">
          <div>
            <div class="switch-title">${escapeHtml(t.permAccessibility)}</div>
            <div class="switch-sub">${escapeHtml(axSubText)}</div>
          </div>
          ${
            !axOk
              ? `<div style="display:flex;gap:6px;align-items:center;flex-shrink:0;">
                  <button class="btn btn-sm ${axBtnClass}" data-perm="${axPermKind}">
                    ${axBtnLabel}
                  </button>
                  <button class="btn btn-sm btn-ghost" data-perm="repair_accessibility" title="${escapeHtml(t.permRepairHint)}">${escapeHtml(t.permRepairBtn)}</button>
                </div>`
              : `<button class="btn btn-sm ${axBtnClass}" data-perm="${axPermKind}">
                  ${axBtnLabel}
                </button>`
          }
        </div>
        <div class="list-item">
          <div>
            <div class="switch-title">${escapeHtml(t.quickActionsTitle)}</div>
            <div class="switch-sub">${qa?.convertInstalled ? escapeHtml(t.qaInstalled) : escapeHtml(t.qaNotInstalled)}</div>
          </div>
          <button class="btn btn-sm ${qa?.convertInstalled ? "btn-ghost" : "btn-accent"}" id="welcome-install-qa">
            ${qa?.convertInstalled ? iconSvg("check", 14) : escapeHtml(t.installQaBtn)}
          </button>
        </div>
      </div>
      <div class="switch-row" style="margin-top:6px;">
        <div class="switch-copy">
          <span class="switch-title">${escapeHtml(t.gazeOrbLabel)}</span>
        </div>
        <label class="toggle">
          <input type="checkbox" id="welcome-gaze-toggle" ${settings?.enableGazeOrb ? "checked" : ""} />
          <span class="toggle-slider"></span>
        </label>
      </div>
      `
      : `
      <div style="display:flex;gap:10px;align-items:center;margin-top:6px;">
        <span class="kbd">Drag + ↓</span>
        <span class="kbd">⌥F</span>
        <span class="kbd">Tab / Scroll</span>
        <span class="kbd">Space</span>
      </div>
      `;

    root.innerHTML = `
      <div class="welcome-shell">
        <div class="welcome-card">
          <span class="welcome-badge">${escapeHtml(cur.badge)}</span>
          <h1 class="welcome-title">${escapeHtml(cur.title)}</h1>
          <p class="welcome-body">${escapeHtml(cur.body)}</p>
          ${permRowsHtml}
        </div>
        <div class="welcome-footer">
          <button class="btn btn-ghost" id="welcome-skip">${escapeHtml(t.welcomeSkipBtn)}</button>
          <div class="step-dots" aria-label="Step progress">
            ${steps.map((_, i) => `<span class="step-dot ${i === step ? "active" : ""}"></span>`).join("")}
          </div>
          <div style="display:flex;gap:8px;">
            ${step > 0 ? `<button class="btn" id="welcome-back">${escapeHtml(t.welcomeBackBtn)}</button>` : ""}
            <button class="btn btn-accent" id="welcome-next">
              ${escapeHtml(isLast ? t.welcomeFinishBtn : t.welcomeNextBtn)}
            </button>
          </div>
        </div>
      </div>
    `;

    root.querySelector("#welcome-skip")?.addEventListener("click", () => void finishTour(false));
    root.querySelector("#welcome-back")?.addEventListener("click", () => {
      if (step > 0) {
        step--;
        render();
      }
    });
    root.querySelector("#welcome-next")?.addEventListener("click", () => {
      if (isLast) {
        void finishTour(true);
      } else {
        step++;
        render();
        if (isOnLastStep()) {
          void refreshPermissionsAndQa(false);
        }
      }
    });

    root.querySelector("#welcome-refresh-perms")?.addEventListener("click", () => {
      void refreshPermissionsAndQa(true);
    });

    root.querySelectorAll<HTMLButtonElement>("[data-perm]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const kind = btn.dataset.perm as
          | "accessibility_prompt"
          | "open_accessibility"
          | "open_automation"
          | "open_input_monitoring"
          | "repair_accessibility";
        if (!isTauriRuntime()) return;
        perms = await api.requestPermission(kind);
        render();
      });
    });

    root.querySelector("#welcome-install-qa")?.addEventListener("click", async () => {
      if (!isTauriRuntime()) return;
      qa = await api.installFinderQuickActions(true);
      render();
    });

    const gazeToggle = root.querySelector<HTMLInputElement>("#welcome-gaze-toggle");
    gazeToggle?.addEventListener("change", async () => {
      if (!settings || !isTauriRuntime()) return;
      settings = await api.saveSettings({
        ...settings,
        enableGazeOrb: gazeToggle.checked,
      });
    });
  };

  render();

  await listenEvent<PermissionsStatus>("permissions:changed", (next) => {
    const before = permSnapshot(perms, qa);
    perms = {
      ...(perms ?? { accessibility: false, automationFinder: "unknown", inputMonitoring: false }),
      ...next,
    };
    if (permSnapshot(perms, qa) !== before) {
      render();
    }
  });

  await listenEvent<FlipSettings>("settings:changed", (next) => {
    settings = next;
    render();
  });
}
