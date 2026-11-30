import { describe, expect, test } from "bun:test";
import { GazeDwellTracker, clampDwellMs } from "../src/gazeDwell";
import { resolveUiLocale, tStrings } from "../src/i18n";
import type { BrowserDropCandidate, QuickToolDefinition, WheelFormatOption } from "../src/types";
import { contrastRatio } from "../src/views/PreviewView";
import {
  FAN_INNER_RADIUS,
  FAN_OUTER_RADIUS,
  fitFan,
  hitFanChild,
  hitPrimarySlice,
  partitionFormats,
  partitionQuickTools,
  PRIMARY_CAPACITY,
  PRIMARY_INNER_RADIUS,
  PRIMARY_OUTER_RADIUS,
  semanticGroupLabel,
  WHEEL_CENTER,
} from "../src/wheelLayout";

function makeFormat(extension: string, category: string): WheelFormatOption {
  return {
    extension,
    shortLabel: extension.toUpperCase(),
    displayName: extension.toUpperCase(),
    category,
    isFavorite: false,
    isLastUsed: false,
    hopCount: 1,
    engineSummary: "TestEngine",
  };
}

describe("WheelLayout alignment with upstream FLIP", () => {
  test("<= 8 formats stay on the primary ring with no overflow groups", () => {
    const formats = ["png", "jpg", "webp", "bmp", "gif", "tiff", "heic", "avif"].map((e) =>
      makeFormat(e, "RasterAndRaw"),
    );
    const slots = partitionFormats(formats, "en");
    expect(slots).toHaveLength(8);
    expect(slots.every((s) => s.children.length === 0)).toBe(true);
  });

  test("9..17 formats allocate 7 primary + 1 semantic overflow fan", () => {
    const formats = [
      makeFormat("png", "RasterAndRaw"),
      makeFormat("jpg", "RasterAndRaw"),
      makeFormat("webp", "RasterAndRaw"),
      makeFormat("bmp", "RasterAndRaw"),
      makeFormat("gif", "RasterAndRaw"),
      makeFormat("tiff", "RasterAndRaw"),
      makeFormat("heic", "RasterAndRaw"),
      makeFormat("avif", "RasterAndRaw"),
      makeFormat("ico", "RasterAndRaw"),
      makeFormat("tga", "RasterAndRaw"),
    ];
    const slots = partitionFormats(formats, "en");
    expect(slots).toHaveLength(PRIMARY_CAPACITY);
    expect(slots[7].format).toBeNull();
    expect(slots[7].label).toBe("+ IMAGES");
    expect(slots[7].children.map((c) => c.format?.extension)).toEqual(["avif", "ico", "tga"]);
  });

  test("> 17 formats split into 6 primary + 2 semantic fan groups", () => {
    const formats: WheelFormatOption[] = [];
    for (let i = 0; i < 10; i++) formats.push(makeFormat(`img${i}`, "RasterAndRaw"));
    for (let i = 0; i < 6; i++) formats.push(makeFormat(`doc${i}`, "DocumentAndEmail"));
    for (let i = 0; i < 4; i++) formats.push(makeFormat(`dat${i}`, "DataAndConfig"));

    const slots = partitionFormats(formats, "it");
    expect(slots).toHaveLength(PRIMARY_CAPACITY);
    expect(slots[6].children.length).toBeGreaterThan(0);
    expect(slots[7].children.length).toBeGreaterThan(0);
    expect(slots[6].label).toBe("+ DOC");
    expect(slots[7].label).toBe("+ EXTRA");
  });

  test("semantic group labels match IT/EN upstream taxonomy", () => {
    expect(semanticGroupLabel("RasterAndRaw", "it")).toBe("+ IMMAGINI");
    expect(semanticGroupLabel("ArchiveAndDisk", "en")).toBe("+ ARCHIVES");
    expect(semanticGroupLabel("Model3D", "en")).toBe("+ 3D/CAD");
    expect(semanticGroupLabel("Subtitle", "it")).toBe("+ SOTTOT.");
  });

  test("fitFan keeps child sectors inside tight viewport without clipping", () => {
    const fan = fitFan(0, 8, 5, { x: 0, y: 0, width: 600, height: 600 });
    expect(fan).not.toBeNull();
    expect(fan!.outerRadius).toBeGreaterThanOrEqual(246);
    expect(fan!.outerRadius).toBeLessThanOrEqual(FAN_OUTER_RADIUS);

    // Hit center of primary slice 0 (12 o'clock: x=300, y=300 - 140)
    expect(hitPrimarySlice(WHEEL_CENTER.x, WHEEL_CENTER.y - 140, 8)).toBe(0);
    expect(hitPrimarySlice(WHEEL_CENTER.x, WHEEL_CENTER.y, 8)).toBe(-1);

    // Hit inside outer fan radius bounds
    const midFanR = (FAN_INNER_RADIUS + fan!.outerRadius) / 2;
    const hitIdx = hitFanChild(fan, WHEEL_CENTER.x, WHEEL_CENTER.y - midFanR);
    expect(hitIdx).toBeGreaterThanOrEqual(0);
    expect(hitIdx).toBeLessThan(5);
  });

  test("quick tools expose crop, rotate & target_size presets as fan children", () => {
    const tools: QuickToolDefinition[] = [
      {
        id: "crop",
        shortLabel: "CROP",
        nameIt: "Ritaglia",
        nameEn: "Crop",
        descriptionIt: "",
        descriptionEn: "",
        iconGlyph: "crop",
        accentHex: "#FF7A18",
        isBatchTool: false,
        requiresPreviewUi: true,
        targetExtensionOverride: null,
      },
      {
        id: "rotate",
        shortLabel: "ROTATE",
        nameIt: "Ruota",
        nameEn: "Rotate",
        descriptionIt: "",
        descriptionEn: "",
        iconGlyph: "rotate",
        accentHex: "#FF7A18",
        isBatchTool: false,
        requiresPreviewUi: false,
        targetExtensionOverride: null,
      },
    ];
    const slots = partitionQuickTools(tools, "en");
    expect(slots).toHaveLength(2);
    expect(slots[0].children.map((c) => c.label)).toContain("9:16 BLUR");
    expect(slots[1].children.map((c) => c.label)).toContain("FLIP H");
  });

  test("radii match upstream WPF geometry constants", () => {
    expect(PRIMARY_INNER_RADIUS).toBe(56);
    expect(PRIMARY_OUTER_RADIUS).toBe(207);
    expect(FAN_INNER_RADIUS).toBe(217);
  });
});

describe("GazeDwellTracker & localization", () => {
  test("clamps dwell between 600ms and 2500ms and respects 8px hysteresis", () => {
    expect(clampDwellMs(100)).toBe(600);
    expect(clampDwellMs(9000)).toBe(2500);

    const activations: string[] = [];
    const progressValues: number[] = [];
    const tracker = new GazeDwellTracker({
      dwellMs: 800,
      onProgress: (_t, p) => progressValues.push(p),
      onActivate: (id) => activations.push(id),
    });

    tracker.pointerMove("slice:webp", 100, 100, 1000);
    // Jitter <= 8px does NOT reset dwell start
    tracker.pointerMove("slice:webp", 104, 103, 1500);
    expect(tracker.step(1600)).toBeCloseTo(0.75, 2);

    // Larger movement > 8px resets timer
    tracker.pointerMove("slice:webp", 125, 100, 1650);
    expect(tracker.step(1850)).toBeCloseTo(0.25, 2);

    // Reaching dwellMs activates once and prevents double activation until target leaves
    tracker.step(2500);
    tracker.step(2900);
    expect(activations).toEqual(["slice:webp"]);
    tracker.dispose();
  });

  test("resolves IT / EN locales cleanly and aligns Presets copy", () => {
    expect(resolveUiLocale("it-IT")).toBe("it");
    expect(resolveUiLocale("en_US")).toBe("en");
    expect(tStrings("it").wheelTools).toBe("Strumenti");
    expect(tStrings("en").wheelTools).toBe("Tools");
    expect(tStrings("it").navHistory).toContain("Preset");
    expect(tStrings("en").recipesTitle).toContain("Presets");
  });

  test("WCAG contrast ratio and BrowserDropCandidate contract match backend", () => {
    expect(contrastRatio("#000000", "#FFFFFF")).toBeCloseTo(21, 2);
    expect(contrastRatio("#FFFFFF", "#FFFFFF")).toBeCloseTo(1, 2);
    const cand: BrowserDropCandidate = {
      rawUri: "https://example.com/photo.webp",
      guessedExtension: "webp",
      suggestedFileName: "photo.webp",
      isDataUri: false,
    };
    expect(cand.guessedExtension).toBe("webp");
    expect(cand.isDataUri).toBe(false);
  });
});
