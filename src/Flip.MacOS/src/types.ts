export type UiLocale = "en" | "it";
export type LanguagePreference = "auto" | "en" | "it";

export type OutputDirectoryMode = "sameAsSource" | "customFolder" | "subfolderOnBatch";
export type ConflictPolicy = "autoNumber" | "overwrite" | "skip";
export type HardwareAcceleration = "auto" | "preferGpu" | "cpuOnly";
export type FormatGrade = "Everyday" | "General" | "Specialist" | "Legacy";

export interface ClipboardShortcutGesture {
  enabled: boolean;
  key: string;
  command: boolean;
  control: boolean;
  shift: boolean;
  option: boolean;
}

export interface WatchFolderRule {
  id: string;
  name: string;
  folderPath: string;
  targetExtension: string;
  enabled: boolean;
  includeSubfolders: boolean;
  moveOriginalsToSubfolder: boolean;
  originalsSubfolderName: string;
  sourceExtensionsFilter: string[];
}

export interface FlipRecipe {
  id: string;
  name: string;
  description: string;
  steps: string[];
  createdUtc: string;
}

export interface RecentConversion {
  id: string;
  timestampUtc: string;
  sourcePath: string;
  sourceExtension: string;
  targetExtension: string;
  outputPath: string;
  outputPaths: string[];
  sourceBytes: number;
  outputBytes: number;
  durationMs: number;
  engineName: string;
  routeSummary: string;
  succeeded: boolean;
  errorMessage: string | null;
  trashedOriginalPath: string | null;
}

export interface FlipSettings {
  schemaVersion: number;
  soundEnabled: boolean;
  gestureEnabled: boolean;
  triggerKey: string;
  idleShortcut: string;
  clipboardShortcut: ClipboardShortcutGesture;
  wheelMouseButton: number;
  hapticIntensity: string;
  logitechHapticsEnabled: boolean;
  language: string;
  launchAtLogin: boolean;
  hasCompletedFirstRunTour: boolean;
  checkUpdatesAutomatically: boolean;

  outputMode: OutputDirectoryMode;
  customOutputFolder: string | null;
  subfolderName: string;
  conflictPolicy: ConflictPolicy;
  replaceOriginal: boolean;
  keepOnlyIfSmaller: boolean;
  stripMetadata: boolean;
  stripGpsExif: boolean;
  hardwareAcceleration: HardwareAcceleration;
  lastSuccessfulTargetBySourceExt: Record<string, string>;

  wheelMaxGrade: FormatGrade;
  enabledSpecialistFields: string[];
  favoriteFormats: string[];
  wheelSectorOrder: string[];
  hiddenFormats: string[];
  enableFlipWithTabOrScroll: boolean;
  enableScreenEdgeAura: boolean;
  enableGazeOrb: boolean;
  gazeDwellMs: number;
  showQuickToolsFace: boolean;
  enabledBackSideTools: string[];

  imageQuality: number;
  imageMaxDimension: number;
  imageGrayscale: boolean;
  icoSizes: number[];
  pdfDpi: number;
  pdfAProfile: string;
  ocrLanguage: string;
  videoBitrateKbps: number;
  videoCrf: number;
  audioBitrateKbps: number;
  videoResolutionPreset: string;
  gifFps: number;
  gifMaxWidth: number;
  archiveCompressionLevel: number;
  whisperLanguage: string;
  whisperModelPath: string | null;

  ffmpegPath: string | null;
  pandocPath: string | null;
  libreofficePath: string | null;
  calibrePath: string | null;
  ghostscriptPath: string | null;
  whisperCliPath: string | null;

  watchFolders: WatchFolderRule[];
  recipes: FlipRecipe[];
  recentConversions: RecentConversion[];
  clipboardFlipEnabled: boolean;
  browserDropEnabled: boolean;
  evidenceLoggingEnabled: boolean;
  totalConversionsCount: number;
  totalBytesSaved: number;
}

export interface WheelFormatOption {
  extension: string;
  shortLabel: string;
  displayName: string;
  category: string;
  isFavorite: boolean;
  isLastUsed: boolean;
  hopCount: number;
  engineSummary: string;
}

export interface QuickToolDefinition {
  id: string;
  shortLabel: string;
  nameIt: string;
  nameEn: string;
  descriptionIt: string;
  descriptionEn: string;
  iconGlyph: string;
  accentHex: string;
  isBatchTool: boolean;
  requiresPreviewUi: boolean;
  targetExtensionOverride: string | null;
}

export interface ExtensionGroupPlan {
  extension: string;
  count: number;
  files: string[];
  targets: string[];
}

export interface BrowserDropCandidate {
  rawUri: string;
  guessedExtension: string;
  suggestedFileName: string;
  isDataUri: boolean;
}

export interface WheelStatePayload {
  openEpoch?: number;
  files: string[];
  isDrag: boolean;
  isClipboard: boolean;
  clipboardUsesTempStaging: boolean;
  clipboardDescription: string | null;
  browserCandidate: BrowserDropCandidate | null;
  face: "formats" | "tools" | string;
  compatibleFormats: WheelFormatOption[];
  quickTools: QuickToolDefinition[];
  extensionGroups: ExtensionGroupPlan[];
  originX: number;
  originY: number;
  availabilityMessage: string;
  primarySourceExt: string;
  family: string | null;
  imageWidth: number | null;
  imageHeight: number | null;
  diagnosticMessage: string;
}

export interface InspectFilesResult {
  files: string[];
  primarySourceExt: string;
  compatibleFormats: WheelFormatOption[];
  quickTools: QuickToolDefinition[];
  extensionGroups: ExtensionGroupPlan[];
  availabilityMessage: string;
  diagnosticMessage: string;
  family: string | null;
  imageWidth: number | null;
  imageHeight: number | null;
}

export interface BatchProgressEvent {
  currentIndex: number;
  totalFiles: number;
  currentFile: string;
  percent: number;
  stage: string;
}

export interface FileConversionReport {
  sourcePath: string;
  targetExtension: string;
  outputPaths: string[];
  trashedOriginalPath: string | null;
  status: string;
  sourceBytes: number;
  outputBytes: number;
  durationMs: number;
  routeSummary: string;
  error: string | null;
}

export interface BatchConversionResult {
  totalFiles: number;
  succeededFiles: number;
  skippedFiles: number;
  failedFiles: number;
  outputPaths: string[];
  trashedPairs: [string, string][];
  reports: FileConversionReport[];
  summaryMessage: string;
}

export interface ConversionCompletePayload {
  success: boolean;
  batch: BatchConversionResult | null;
  zipPath: string | null;
  error: string | null;
  fromBatch?: boolean;
}

export interface InteractiveMeshData {
  positions: number[];
  normals: number[];
  indices: number[];
  vertexCount: number;
  triangleCount: number;
  sizeX: number;
  sizeY: number;
  sizeZ: number;
}

export interface PreviewSessionPayload {
  id: string;
  toolId: string;
  title: string;
  sourcePath: string;
  sourceExt: string;
  previewDir: string;
  kind: "mesh3d" | "image" | "audio" | "pdf" | "archive" | "table" | "text" | "binary" | string;
  primaryImageDataUrl: string | null;
  blueprintImageDataUrl: string | null;
  interactiveMesh: InteractiveMeshData | null;
  hexColors: string[];
  waveformPeaks: number[];
  audioDataUrl: string | null;
  textContent: string | null;
  tableRows: string[][];
  archiveEntries: string[];
  metadata: string;
  generationMs: number;
  imageWidth: number | null;
  imageHeight: number | null;
  pdfPageCount: number | null;
}

export interface HubNavigatePayload {
  tab: string;
  files: string[];
  checkUpdates: boolean;
}

export interface DetectedTools {
  bridge: string | null;
  ffmpeg: string | null;
  ffprobe: string | null;
  pandoc: string | null;
  libreoffice: string | null;
  calibre: string | null;
  ghostscript: string | null;
  whisperCli: string | null;
  whisperModel: string | null;
  pages: boolean;
  numbers: boolean;
  keynote: boolean;
}

export interface EngineStatusPayload {
  tools: DetectedTools;
  imageIo: boolean;
  pdfKit: boolean;
  visionOcr: boolean;
  avFoundation: boolean;
}

export interface CatalogFormatItem {
  extension: string;
  shortLabel: string;
  displayName: string;
  mimeType: string;
  category: string;
  grade: string;
  isInputSupported: boolean;
  isOutputSupported: boolean;
}

export interface PermissionsStatus {
  accessibility: boolean;
  automationFinder: string;
  inputMonitoring: boolean;
}

export interface QuickActionsStatus {
  servicesDir: string;
  convertInstalled: boolean;
  convertPath: string;
  cliExecutable: string | null;
  cliSymlinkPath: string | null;
}

export interface UpdateCheckResult {
  currentVersion: string;
  latestTag: string;
  releaseName: string;
  htmlUrl: string;
  publishedAt: string | null;
  body: string;
  updateAvailable: boolean;
  checkedAtUtc: string;
}

export interface ThumbnailResult {
  ok: boolean;
  pngBase64: string | null;
  width: number | null;
  height: number | null;
  error: string | null;
}
