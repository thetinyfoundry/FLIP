import type { QuickToolDefinition, UiLocale, WheelFormatOption } from "./types";

export const WHEEL_WINDOW_SIZE = 600;
export const WHEEL_CORE_SIZE = 420;
export const WHEEL_CENTER = { x: WHEEL_WINDOW_SIZE / 2, y: WHEEL_WINDOW_SIZE / 2 };

export const PRIMARY_INNER_RADIUS = 56;
export const PRIMARY_OUTER_RADIUS = 207;
export const PRIMARY_LABEL_RADIUS = 141.5;
export const FAN_INNER_RADIUS = PRIMARY_OUTER_RADIUS + 10; // 217
export const FAN_OUTER_RADIUS = 282;
export const FAN_LABEL_RADIUS = (FAN_INNER_RADIUS + FAN_OUTER_RADIUS) / 2; // 249.5
export const PRIMARY_CAPACITY = 8;
export const MAX_FAN_CHILDREN = 10;

export interface Point2D {
  x: number;
  y: number;
}

export interface Rect2D {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface WheelFanChild {
  id: string;
  label: string;
  sublabel?: string;
  format?: WheelFormatOption;
  tool?: QuickToolDefinition;
  toolParams?: Record<string, unknown>;
  openPreview?: boolean;
  accentHex?: string;
}

export interface WheelSlot {
  id: string;
  label: string;
  sublabel?: string;
  format: WheelFormatOption | null;
  tool: QuickToolDefinition | null;
  children: WheelFanChild[];
  isFavorite?: boolean;
  isLastUsed?: boolean;
  accentHex?: string;
}

export interface FittedFan {
  count: number;
  startDeg: number;
  sweepDeg: number;
  outerRadius: number;
  stepDeg: number;
  gapDeg: number;
}

export function extraGroupLabel(locale: UiLocale): string {
  return locale === "it" ? "+ EXTRA" : "+ MORE";
}

export function semanticGroupLabel(category: string, locale: UiLocale): string {
  switch (category) {
    case "RasterAndRaw":
    case "Vector":
      return locale === "it" ? "+ IMMAGINI" : "+ IMAGES";
    case "DocumentAndEmail":
    case "Hwp":
    case "TextAndMarkup":
      return "+ DOC";
    case "Spreadsheet":
    case "Presentation":
      return "+ OFFICE";
    case "Pdf":
      return "+ PDF";
    case "EbookAndComic":
      return "+ EBOOK";
    case "Audio":
      return "+ AUDIO";
    case "Video":
      return "+ VIDEO";
    case "DataAndConfig":
      return locale === "it" ? "+ DATI" : "+ DATA";
    case "ArchiveAndDisk":
      return locale === "it" ? "+ ARCHIVI" : "+ ARCHIVES";
    case "Cad":
    case "Model3D":
    case "Geospatial":
      return "+ 3D/CAD";
    case "Subtitle":
      return locale === "it" ? "+ SOTTOT." : "+ SUBS";
    default:
      return extraGroupLabel(locale);
  }
}

function formatToChild(fmt: WheelFormatOption): WheelFanChild {
  return {
    id: `fmt:${fmt.extension}`,
    label: fmt.shortLabel || fmt.extension.toUpperCase(),
    format: fmt,
  };
}

function formatToSlot(fmt: WheelFormatOption): WheelSlot {
  return {
    id: `fmt:${fmt.extension}`,
    label: fmt.shortLabel || fmt.extension.toUpperCase(),
    format: fmt,
    tool: null,
    children: [],
    isFavorite: fmt.isFavorite,
    isLastUsed: fmt.isLastUsed,
  };
}

/**
 * Exact TypeScript port of upstream `WheelLayout.Partition`.
 * Allocates up to 8 primary radial slices; if more formats fit than 8, overflows into
 * semantic group slices (+ IMAGES, + DOC, + OFFICE, etc.) with up to 2 fan groups.
 */
export function partitionFormats(
  rankedFormats: WheelFormatOption[],
  locale: UiLocale,
): WheelSlot[] {
  if (rankedFormats.length <= PRIMARY_CAPACITY) {
    return rankedFormats.map(formatToSlot);
  }

  const extra = extraGroupLabel(locale);
  if (rankedFormats.length > 7 + MAX_FAN_CHILDREN) {
    const twoSlotCandidates = rankedFormats.slice(6);
    const splitSlots = rankedFormats.slice(0, 6).map(formatToSlot);

    const groupMap = new Map<string, WheelFormatOption[]>();
    for (const fmt of twoSlotCandidates) {
      const lbl = semanticGroupLabel(fmt.category, locale);
      const list = groupMap.get(lbl) ?? [];
      list.push(fmt);
      groupMap.set(lbl, list);
    }

    const grouped = Array.from(groupMap.entries()).sort((a, b) => {
      const weightA = a[0] !== extra ? a[1].length : -1;
      const weightB = b[0] !== extra ? b[1].length : -1;
      return weightB - weightA;
    });

    if (grouped.length >= 2 && grouped[0][0] !== extra) {
      const firstLabel = grouped[0][0];
      const firstChildren = grouped[0][1];
      const secondChildren = twoSlotCandidates.filter(
        (f) => semanticGroupLabel(f.category, locale) !== firstLabel,
      );
      const secondDistinct = Array.from(
        new Set(secondChildren.map((f) => semanticGroupLabel(f.category, locale))),
      );
      const secondLabel =
        secondDistinct.length === 1 && secondDistinct[0] !== firstLabel ? secondDistinct[0] : extra;

      splitSlots.push({
        id: `grp:1:${firstLabel}`,
        label: firstLabel,
        format: null,
        tool: null,
        children: firstChildren.map(formatToChild),
      });
      splitSlots.push({
        id: `grp:2:${secondLabel}`,
        label: secondLabel,
        format: null,
        tool: null,
        children: secondChildren.map(formatToChild),
      });
      return splitSlots;
    }

    const half = Math.floor((twoSlotCandidates.length + 1) / 2);
    const part1 = twoSlotCandidates.slice(0, half);
    const part2 = twoSlotCandidates.slice(half);
    const labels1 = Array.from(
      new Set(part1.map((f) => semanticGroupLabel(f.category, locale))),
    );
    const label1 = labels1.length === 1 ? labels1[0] : extra;
    const label2 =
      label1 === extra ? (locale === "it" ? "+ FORMATI" : "+ FORMATS") : extra;

    splitSlots.push({
      id: `grp:1:${label1}`,
      label: label1,
      format: null,
      tool: null,
      children: part1.map(formatToChild),
    });
    splitSlots.push({
      id: `grp:2:${label2}`,
      label: label2,
      format: null,
      tool: null,
      children: part2.map(formatToChild),
    });
    return splitSlots;
  }

  const directCount = PRIMARY_CAPACITY - 1;
  const slots = rankedFormats.slice(0, directCount).map(formatToSlot);
  const remaining = rankedFormats.slice(directCount);
  const distinctLabels = Array.from(
    new Set(remaining.map((f) => semanticGroupLabel(f.category, locale))),
  );
  const singleLabel = distinctLabels.length === 1 ? distinctLabels[0] : extra;

  slots.push({
    id: `grp:${singleLabel}`,
    label: singleLabel,
    format: null,
    tool: null,
    children: remaining.map(formatToChild),
  });
  return slots;
}

export function getToolPresets(
  tool: QuickToolDefinition,
  locale: UiLocale,
): WheelFanChild[] {
  switch (tool.id) {
    case "rotate":
      return [
        { id: "tool:rotate:90", label: "90°", tool, toolParams: { angle: "90" } },
        { id: "tool:rotate:180", label: "180°", tool, toolParams: { angle: "180" } },
        { id: "tool:rotate:270", label: "270°", tool, toolParams: { angle: "270" } },
        {
          id: "tool:rotate:flip_h",
          label: locale === "it" ? "SPEC. H" : "FLIP H",
          tool,
          toolParams: { angle: "flip_h" },
        },
        {
          id: "tool:rotate:flip_v",
          label: locale === "it" ? "SPEC. V" : "FLIP V",
          tool,
          toolParams: { angle: "flip_v" },
        },
      ];
    case "crop":
      return [
        { id: "tool:crop:1:1", label: "1:1", tool, toolParams: { ratio: "1:1" } },
        { id: "tool:crop:16:9", label: "16:9", tool, toolParams: { ratio: "16:9" } },
        { id: "tool:crop:9:16", label: "9:16", tool, toolParams: { ratio: "9:16" } },
        { id: "tool:crop:4:3", label: "4:3", tool, toolParams: { ratio: "4:3" } },
        {
          id: "tool:crop:blur",
          label: "9:16 BLUR",
          tool,
          toolParams: { ratio: "9:16 blur" },
        },
        {
          id: "tool:crop:free",
          label: locale === "it" ? "LIBERO…" : "FREE…",
          tool,
          openPreview: true,
        },
      ];
    case "target_size":
      return [
        { id: "tool:target_size:1", label: "< 1 MB", tool, toolParams: { target_mb: 1 } },
        { id: "tool:target_size:2", label: "< 2 MB", tool, toolParams: { target_mb: 2 } },
        { id: "tool:target_size:8", label: "< 8 MB", tool, toolParams: { target_mb: 8 } },
        { id: "tool:target_size:25", label: "< 25 MB", tool, toolParams: { target_mb: 25 } },
      ];
    default:
      return [];
  }
}

export function partitionQuickTools(
  tools: QuickToolDefinition[],
  locale: UiLocale,
): WheelSlot[] {
  const toSlot = (tool: QuickToolDefinition): WheelSlot => ({
    id: `tool:${tool.id}`,
    label: tool.shortLabel,
    sublabel: locale === "it" ? tool.nameIt : tool.nameEn,
    format: null,
    tool,
    children: getToolPresets(tool, locale),
    accentHex: tool.accentHex,
  });

  if (tools.length <= PRIMARY_CAPACITY) {
    return tools.map(toSlot);
  }

  const direct = tools.slice(0, PRIMARY_CAPACITY - 1).map(toSlot);
  const rest = tools.slice(PRIMARY_CAPACITY - 1).map((tool): WheelFanChild => ({
    id: `tool:${tool.id}`,
    label: tool.shortLabel,
    tool,
    openPreview: tool.requiresPreviewUi,
    accentHex: tool.accentHex,
  }));

  direct.push({
    id: "tool-grp:more",
    label: extraGroupLabel(locale),
    format: null,
    tool: null,
    children: rest,
  });
  return direct;
}

export function pointAtRadiusAngle(
  radius: number,
  angleDeg: number,
  center: Point2D = WHEEL_CENTER,
): Point2D {
  const rad = (angleDeg * Math.PI) / 180;
  return {
    x: center.x + radius * Math.sin(rad),
    y: center.y - radius * Math.cos(rad),
  };
}

function rectContains(rect: Rect2D, pt: Point2D): boolean {
  return (
    pt.x >= rect.x &&
    pt.x <= rect.x + rect.width &&
    pt.y >= rect.y &&
    pt.y <= rect.y + rect.height
  );
}

/**
 * Exact port of `WheelLayout.FitFan` edge-avoidance geometry.
 */
export function fitFan(
  parentIndex: number,
  primaryCount: number,
  childCount: number,
  workArea: Rect2D = { x: 4, y: 4, width: WHEEL_WINDOW_SIZE - 8, height: WHEEL_WINDOW_SIZE - 8 },
  center: Point2D = WHEEL_CENTER,
): FittedFan | null {
  if (primaryCount <= 0 || childCount <= 0) return null;
  const parentAngle = (parentIndex * 360) / primaryCount;
  const preferredSweep = Math.min(156, childCount * 24);
  const insetArea: Rect2D = {
    x: workArea.x + 3,
    y: workArea.y + 3,
    width: Math.max(0, workArea.width - 6),
    height: Math.max(0, workArea.height - 6),
  };

  const tryFit = (angle: number, radius: number, sweep: number): FittedFan | null => {
    const start = angle - sweep / 2;
    const end = start + sweep;
    if (
      !rectContains(insetArea, pointAtRadiusAngle(radius, start, center)) ||
      !rectContains(insetArea, pointAtRadiusAngle(radius, end, center)) ||
      !rectContains(insetArea, pointAtRadiusAngle(FAN_INNER_RADIUS, start, center)) ||
      !rectContains(insetArea, pointAtRadiusAngle(FAN_INNER_RADIUS, end, center))
    ) {
      return null;
    }

    for (let cardinal = Math.ceil(start / 90) * 90; cardinal < end; cardinal += 90) {
      if (
        !rectContains(insetArea, pointAtRadiusAngle(radius, cardinal, center)) ||
        !rectContains(insetArea, pointAtRadiusAngle(FAN_INNER_RADIUS, cardinal, center))
      ) {
        return null;
      }
    }

    const step = sweep / childCount;
    return {
      count: childCount,
      startDeg: start,
      sweepDeg: sweep,
      outerRadius: radius,
      stepDeg: step,
      gapDeg: Math.min(1.1, step * 0.09),
    };
  };

  const findAtRadius = (radius: number, sweep: number): FittedFan | null => {
    for (let shift = 0; shift <= 180; shift++) {
      const cw = tryFit(parentAngle + shift, radius, sweep);
      if (cw) return cw;
      if (shift > 0) {
        const ccw = tryFit(parentAngle - shift, radius, sweep);
        if (ccw) return ccw;
      }
    }
    return null;
  };

  for (let radius = FAN_OUTER_RADIUS; radius >= 246; radius -= 12) {
    const fan = findAtRadius(radius, preferredSweep);
    if (fan) return fan;
  }

  for (let sweep = preferredSweep - 6; sweep >= 12; sweep -= 6) {
    const fan = findAtRadius(246, sweep);
    if (fan) return fan;
  }

  // Always provide a clamped fallback fan even in tight viewports
  const step = preferredSweep / childCount;
  return {
    count: childCount,
    startDeg: parentAngle - preferredSweep / 2,
    sweepDeg: preferredSweep,
    outerRadius: 246,
    stepDeg: step,
    gapDeg: Math.min(1.1, step * 0.09),
  };
}

export function fanChildAngle(fan: FittedFan, index: number): number {
  return fan.startDeg + (index + 0.5) * fan.stepDeg;
}

export function pointerAngleDeg(x: number, y: number, center: Point2D = WHEEL_CENTER): number {
  const dx = x - center.x;
  const dy = y - center.y;
  const deg = (Math.atan2(dx, -dy) * 180) / Math.PI;
  return ((deg % 360) + 360) % 360;
}

export function hitPrimarySlice(
  x: number,
  y: number,
  count: number,
  center: Point2D = WHEEL_CENTER,
): number {
  if (count <= 0) return -1;
  const r = Math.hypot(x - center.x, y - center.y);
  if (r < PRIMARY_INNER_RADIUS || r > PRIMARY_OUTER_RADIUS) {
    return -1;
  }
  const step = 360 / count;
  const angle = pointerAngleDeg(x, y, center);
  const shifted = ((angle + step / 2) % 360 + 360) % 360;
  return Math.floor(shifted / step) % count;
}

export function hitFanChild(
  fan: FittedFan | null,
  x: number,
  y: number,
  center: Point2D = WHEEL_CENTER,
): number {
  if (!fan || fan.count <= 0) return -1;
  const r = Math.hypot(x - center.x, y - center.y);
  if (r < FAN_INNER_RADIUS || r > fan.outerRadius + 4) {
    return -1;
  }
  const angle = pointerAngleDeg(x, y, center);
  const offset = ((angle - fan.startDeg) % 360 + 360) % 360;
  if (offset >= fan.sweepDeg) return -1;
  const idx = Math.floor(offset / fan.stepDeg);
  const within = offset - idx * fan.stepDeg;
  return within >= fan.gapDeg && within <= fan.stepDeg - fan.gapDeg ? idx : -1;
}

export function sectorSvgPath(
  innerRadius: number,
  outerRadius: number,
  startDeg: number,
  endDeg: number,
  center: Point2D = WHEEL_CENTER,
): string {
  const span = endDeg - startDeg;
  if (span >= 359.99) {
    const outerTop = pointAtRadiusAngle(outerRadius, 0, center);
    const outerBot = pointAtRadiusAngle(outerRadius, 180, center);
    const innerTop = pointAtRadiusAngle(innerRadius, 0, center);
    const innerBot = pointAtRadiusAngle(innerRadius, 180, center);
    return [
      `M ${outerTop.x.toFixed(2)} ${outerTop.y.toFixed(2)}`,
      `A ${outerRadius} ${outerRadius} 0 1 1 ${outerBot.x.toFixed(2)} ${outerBot.y.toFixed(2)}`,
      `A ${outerRadius} ${outerRadius} 0 1 1 ${outerTop.x.toFixed(2)} ${outerTop.y.toFixed(2)}`,
      `M ${innerTop.x.toFixed(2)} ${innerTop.y.toFixed(2)}`,
      `A ${innerRadius} ${innerRadius} 0 1 0 ${innerBot.x.toFixed(2)} ${innerBot.y.toFixed(2)}`,
      `A ${innerRadius} ${innerRadius} 0 1 0 ${innerTop.x.toFixed(2)} ${innerTop.y.toFixed(2)}`,
      "Z",
    ].join(" ");
  }

  const largeArc = span > 180 ? 1 : 0;
  const p1 = pointAtRadiusAngle(outerRadius, startDeg, center);
  const p2 = pointAtRadiusAngle(outerRadius, endDeg, center);
  const p3 = pointAtRadiusAngle(innerRadius, endDeg, center);
  const p4 = pointAtRadiusAngle(innerRadius, startDeg, center);
  return [
    `M ${p1.x.toFixed(2)} ${p1.y.toFixed(2)}`,
    `A ${outerRadius} ${outerRadius} 0 ${largeArc} 1 ${p2.x.toFixed(2)} ${p2.y.toFixed(2)}`,
    `L ${p3.x.toFixed(2)} ${p3.y.toFixed(2)}`,
    `A ${innerRadius} ${innerRadius} 0 ${largeArc} 0 ${p4.x.toFixed(2)} ${p4.y.toFixed(2)}`,
    "Z",
  ].join(" ");
}

export function fitLabelFontSize(label: string, isFan = false): number {
  const len = label.length;
  if (isFan) {
    if (len <= 4) return 11.5;
    if (len <= 7) return 10;
    return 8.5;
  }
  if (len <= 4) return 13.5;
  if (len <= 7) return 12;
  if (len <= 10) return 10.5;
  return 9.5;
}
