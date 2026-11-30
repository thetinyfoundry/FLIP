export interface GazeDwellOptions {
  dwellMs: number;
  tickMs?: number;
  hysteresisPx?: number;
  onProgress: (targetId: string | null, progress: number) => void;
  onActivate: (targetId: string) => void;
}

/**
 * Upstream GazeDwell timer port (`GazeOrbWindow.cs` / `Wheel.cs` gaze hover).
 * Uses a 25ms tick timer, 8px movement hysteresis to reset stillness timer,
 * and requires pointer exit (or target switch) before re-activating the same item.
 */
export class GazeDwellTracker {
  private dwellMs: number;
  private readonly tickMs: number;
  private readonly hysteresisPx: number;
  private readonly onProgress: (targetId: string | null, progress: number) => void;
  private readonly onActivate: (targetId: string) => void;

  private activeTarget: string | null = null;
  private anchorX = 0;
  private anchorY = 0;
  private hoverStartedAt = 0;
  private activatedForTarget = false;
  private timerId: ReturnType<typeof setInterval> | null = null;

  constructor(opts: GazeDwellOptions) {
    this.dwellMs = clampDwellMs(opts.dwellMs);
    this.tickMs = opts.tickMs ?? 25;
    this.hysteresisPx = opts.hysteresisPx ?? 8;
    this.onProgress = opts.onProgress;
    this.onActivate = opts.onActivate;
  }

  public setDwellMs(ms: number): void {
    this.dwellMs = clampDwellMs(ms);
  }

  public getDwellMs(): number {
    return this.dwellMs;
  }

  public pointerMove(targetId: string | null, x: number, y: number, now = Date.now()): void {
    if (!targetId) {
      this.reset();
      return;
    }

    if (this.activeTarget !== targetId) {
      this.activeTarget = targetId;
      this.anchorX = x;
      this.anchorY = y;
      this.hoverStartedAt = now;
      this.activatedForTarget = false;
      this.ensureTimer();
      this.onProgress(targetId, 0);
      return;
    }

    if (this.activatedForTarget) {
      return;
    }

    const dx = x - this.anchorX;
    const dy = y - this.anchorY;
    if (Math.hypot(dx, dy) > this.hysteresisPx) {
      this.anchorX = x;
      this.anchorY = y;
      this.hoverStartedAt = now;
      this.onProgress(targetId, 0);
    }
  }

  public step(now = Date.now()): number {
    if (!this.activeTarget || this.activatedForTarget) {
      return 0;
    }
    const elapsed = Math.max(0, now - this.hoverStartedAt);
    const ratio = Math.min(1, elapsed / this.dwellMs);
    this.onProgress(this.activeTarget, ratio);
    if (ratio >= 1) {
      this.activatedForTarget = true;
      const target = this.activeTarget;
      this.stopTimer();
      this.onActivate(target);
    }
    return ratio;
  }

  public reset(): void {
    const hadTarget = this.activeTarget !== null;
    this.activeTarget = null;
    this.activatedForTarget = false;
    this.stopTimer();
    if (hadTarget) {
      this.onProgress(null, 0);
    }
  }

  public dispose(): void {
    this.stopTimer();
    this.activeTarget = null;
    this.activatedForTarget = false;
  }

  private ensureTimer(): void {
    if (this.timerId !== null) return;
    this.timerId = setInterval(() => {
      this.step();
    }, this.tickMs);
  }

  private stopTimer(): void {
    if (this.timerId !== null) {
      clearInterval(this.timerId);
      this.timerId = null;
    }
  }
}

export function clampDwellMs(raw: number): number {
  if (!Number.isFinite(raw)) return 1000;
  return Math.max(600, Math.min(2500, Math.round(raw)));
}
