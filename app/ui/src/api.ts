// Typed wrappers around the Rust commands in app/src-tauri/src/lib.rs.
import { invoke } from "@tauri-apps/api/core";

export type Stage = "detect" | "ocr" | "translate" | "inpaint" | "typeset";
export const STAGES: Stage[] = ["detect", "ocr", "translate", "inpaint", "typeset"];
export const STAGE_NAMES: Record<Stage, string> = {
  detect: "Detect",
  ocr: "OCR",
  translate: "Translate",
  inpaint: "Inpaint",
  typeset: "Typeset",
};
export type Status = "none" | "ok" | "stale" | "failed";
/** x, y, width, height in page pixels. */
export type Box = [number, number, number, number];
export type Kind = "bubble_text" | "free_text" | "sfx";
export type Rgb = [number, number, number];

export interface RegionStyle {
  font?: string | null;
  size_pt?: number | null;
  align?: "left" | "center" | "right" | null;
  color?: Rgb | null;
  outline?: Rgb | null;
  bold?: boolean | null;
  italic?: boolean | null;
  /** The box the user put the lettering in. */
  place?: Box | null;
}

export interface Region {
  id: number;
  page_id: number;
  seq: number;
  kind: Kind;
  bbox: Box;
  bubble: Box | null;
  direction: string;
  skip: boolean;
  edited: boolean;
  source_text: string;
  ocr_conf: number | null;
  target_text: string;
  source_edited: boolean;
  target_edited: boolean;
  style: RegionStyle;
  review: string | null;
  /** Around the finished lettering. */
  frame: Box | null;
  issues?: string[];
}

export interface PageInfo {
  id: number;
  seq: number;
  width: number;
  height: number;
  strip: number | null;
  mask_edited: boolean;
  status: Status[];
  errors: (string | null)[];
  version: string;
  image: string;
  issues: number;
  /** The folder or file the page was imported from. */
  chapter: string | null;
}

export interface Profile {
  name: string;
  source_lang: string;
  target_lang: string;
  local_only: boolean;
  reading_order: "right-to-left" | "left-to-right";
  detect: { model: string; mask_model: string; device: string; threshold: number };
  ocr: { model: string; device: string };
  translate: {
    /** Off: comic pages are only cleaned, for people who translate themselves. Left out when on. */
    enabled?: boolean;
    backend: "llama-server" | "openai-compat" | "anthropic" | "gemini";
    model: string;
    base_url?: string | null;
    api_key_ref?: string | null;
    prompt_style?: string | null;
    pages_per_request: number;
    include_page_image: boolean;
    context_pages: number;
    temperature: number;
    concurrency: number;
    use_gpu: boolean;
    context_tokens: number;
  };
  inpaint: { model: string; device: string; mask_dilate_px: number };
  typeset: {
    font: string;
    /** Lines the original letters larger; "" = the dialogue font. */
    shout_font: string;
    sfx_font: string;
    /** Narration boxes and side text; "" = the dialogue font. */
    box_font: string;
    bold: boolean;
    uppercase: boolean;
    min_size_pt: number;
    max_size_pt: number;
  };
  import: { denoise: boolean; descreen: boolean; upscale_below_px: number; slice_long_strips: string };
  style: { honorifics: "keep" | "adapt"; sfx: "leave" | "annotate" | "replace" };
  /** The second model of the story check. */
  review: {
    backend: Profile["translate"]["backend"];
    model: string;
    base_url?: string | null;
    use_gpu: boolean;
    context_tokens: number;
  };
}

/** Whether pages are translated, or only cleaned. */
export const translates = (p: Profile) => p.translate.enabled !== false;

export interface ProjectInfo {
  dir: string;
  name: string;
  profile: Profile;
  kind: "comic" | "novel";
}
export interface Recent {
  dir: string;
  name: string;
  kind: "comic" | "novel";
}
export type BlockKind = "p" | "h" | "img" | "hr";
export interface Chapter {
  id: number;
  seq: number;
  title: string;
  texts: number;
  done: number;
}
export interface Block {
  id: number;
  chapter_id: number;
  seq: number;
  kind: BlockKind;
  source: string;
  target: string;
  edited: boolean;
}
export type NovelEvent =
  | { type: "started"; total: number; place: string }
  | { type: "progress"; done: number; total: number; chapter: number };
export interface NovelSummary {
  done: number;
  missed: number;
  cancelled: boolean;
  egress: Record<string, number>;
  error: string | null;
}
export type NovelFormat = "epub" | "docx" | "txt" | "md" | "html";
/** Comic pages, and scanned book pages. */
export const FILES = ["jpg", "jpeg", "png", "webp", "avif", "pdf", "cbz", "zip", "cbr", "rar", "epub"];
export const NOVEL_FILES = ["epub", "docx", "txt", "md", "markdown", "html", "htm", "xhtml"];
export interface Term {
  source: string;
  target: string;
  note: string;
}
export interface Character {
  source_name: string;
  target_name: string;
  voice: string;
  gender?: Gender;
  /** Who they are, in a few words. */
  about?: string;
  /** How a model says they talk. */
  speech?: string;
  /** The word in the text that proves a drafted gender. */
  proof?: string;
  /** The line it is in, with its number. */
  proof_line?: string;
  /** Fields a model filled in: "name", "gender", "about". */
  drafted?: string[];
}
export type Gender = "" | "woman" | "man" | "other" | "unknown";
/** Whether a finished translation is followed by the story check. */
export type StoryChoice = "ask" | "always" | "never";
export interface AppSettings {
  story_check: StoryChoice;
}
export interface StoryState {
  /** Why the check cannot run for this project, if it cannot. */
  unavailable: string | null;
  source_lang: string;
  people: Character[];
  notes: { summary: string; synopsis: string; summary_drafted: boolean; drafted_at: string };
  /** Pages with something to check, and those not checked yet or changed since. */
  total: number;
  due: number;
  /** Lines on the pages that are due. */
  lines: number;
  missing: string[];
}
export interface Suggestion {
  /** The region or paragraph. */
  line: number;
  unit: number;
  /** Page or chapter number. */
  label: number;
  number: number;
  source: string;
  now: string;
  suggested: string;
  /** The line with other people in it. */
  others: string[];
  reason: string;
  speaker: string;
  listener: string;
  recommended: boolean;
}
export type StoryEvent =
  | { type: "notes"; place: string; done: number; total: number }
  | { type: "started"; total: number; place: string }
  | { type: "unit-done"; unit: number; done: number; total: number; error: string | null };
export interface StorySummary {
  checked: number;
  open: number;
  failed: [number, string][];
  missed: number;
  drafted: boolean;
  notes_error: string | null;
  cancelled: boolean;
  egress: Record<string, number>;
}
export interface Plan {
  translate: string;
  sends_images: boolean;
  missing: string[];
}
export interface ModelView {
  id: string;
  name: string;
  stage: string;
  license: string;
  license_url: string;
  note: string;
  size: number;
  min_memory_gb: number;
  hosts: string[];
  installed: boolean;
}
export interface Summary {
  done: number;
  failed: [number, Stage, string][];
  cancelled: boolean;
  egress: Record<string, number>;
}
export type RunEvent =
  | { type: "stage-started"; stage: Stage; total: number; place: string }
  | { type: "page-done"; stage: Stage; page: number; done: number; total: number; error: string | null }
  | { type: "stage-finished"; stage: Stage }
  | { type: "finished"; failed: number; cancelled: boolean };
export type ExportFormat = "png" | "jpg" | "webp" | "cbz" | "pdf" | "epub" | "json" | "txt";
/** Which pages an export takes; a range reads like a print dialog: "1-5, 8, 11-13". */
export type ExportPages = "all" | "translated" | { range: string };

export interface ExportOptions {
  fit: [number, number] | null;
  grey: boolean;
  quality: number;
  pages?: ExportPages;
  /** The cleaned art without any lettering. */
  cleaned?: boolean;
  /** One folder of pictures, or one file, per chapter; the destination is a folder. */
  by_chapter?: boolean;
}

/** Languages pages can be read in (each has an OCR model). */
export const SOURCE_LANGS: [string, string][] = [
  ["ja", "Japanese"],
  ["zh", "Chinese (Simplified)"],
  ["zh-hant", "Chinese (Traditional)"],
  ["ko", "Korean"],
  ["en", "English"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["pl", "Polish"],
  ["nl", "Dutch"],
  ["id", "Indonesian"],
  ["ru", "Russian"],
  ["uk", "Ukrainian"],
];

/** Languages to translate into. Any code works; these are offered. */
export const TARGET_LANGS: [string, string][] = [
  ["en", "English"],
  ["es", "Spanish"],
  ["pt", "Portuguese"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["nl", "Dutch"],
  ["pl", "Polish"],
  ["ru", "Russian"],
  ["uk", "Ukrainian"],
  ["zh", "Chinese (Simplified)"],
  ["zh-hant", "Chinese (Traditional)"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["id", "Indonesian"],
  ["vi", "Vietnamese"],
  ["th", "Thai"],
  ["fil", "Filipino"],
  ["ms", "Malay"],
  ["tr", "Turkish"],
  ["ar", "Arabic"],
  ["hi", "Hindi"],
  ["sv", "Swedish"],
  ["cs", "Czech"],
  ["hu", "Hungarian"],
  ["ro", "Romanian"],
  ["el", "Greek"],
  ["he", "Hebrew"],
];

export function langName(code: string): string {
  return (TARGET_LANGS.find(([c]) => c === code) ?? SOURCE_LANGS.find(([c]) => c === code))?.[1] ?? code;
}

export const api = {
  appInfo: () => invoke<{ version: string; home: string; pdf: boolean }>("app_info"),
  openPage: (page: "source" | "releases" | "issues" | "privacy" | "licences") => invoke<void>("open_page", { page }),
  recent: () => invoke<Recent[]>("recent"),
  forgetRecent: (dir: string) => invoke<void>("forget_recent", { dir }),
  clearRecent: () => invoke<void>("clear_recent"),
  openProject: (dir: string) => invoke<ProjectInfo>("open_project", { dir }),
  closeProject: () => invoke<void>("close_project"),
  createProject: (
    inputs: string[],
    dir: string,
    profile: string,
    source?: string,
    target?: string,
    translate?: boolean,
  ) => invoke<ProjectInfo>("create_project", { inputs, dir, profile, source, target, translate }),
  createNovel: (inputs: string[], dir: string, profile: string, source?: string, target?: string) =>
    invoke<[ProjectInfo, string[]]>("create_novel", { inputs, dir, profile, source, target }),
  novelAdd: (inputs: string[]) => invoke<[number, string[]]>("novel_add", { inputs }),
  novelChapters: () => invoke<Chapter[]>("novel_chapters"),
  novelBlocks: (chapter: number) => invoke<Block[]>("novel_blocks", { chapter }),
  novelSetTarget: (block: number, text: string) => invoke<void>("novel_set_target", { block, text }),
  novelTranslate: (chapters: number[] | null, redo: boolean) =>
    invoke<NovelSummary>("novel_translate", { chapters, redo }),
  novelExport: (format: NovelFormat, dest: string, langs: string[], bilingual: boolean) =>
    invoke<[string, { path: string; chapters: number; untranslated: number }][]>("novel_export", {
      format,
      dest,
      langs,
      bilingual,
    }),
  languages: () => invoke<string[]>("languages"),
  switchLanguage: (lang: string) => invoke<ProjectInfo>("switch_language", { lang }),
  removeLanguage: (lang: string) => invoke<void>("remove_language", { lang }),
  exportLanguages: (format: ExportFormat, dest: string, langs: string[], options?: ExportOptions) =>
    invoke<[string, { pages: number; originals: number[]; path: string }][]>("export_languages", {
      format,
      dest,
      langs,
      options,
    }),
  addPages: (inputs: string[]) => invoke<{ pages: number; warnings: string[] }>("add_pages", { inputs }),
  suggestDir: (input: string) => invoke<string>("suggest_dir", { input }),
  pages: () => invoke<PageInfo[]>("pages"),
  regions: (page: number) => invoke<Region[]>("regions", { page }),
  editRegions: (page: number, label: string, regions: Region[]) =>
    invoke<void>("edit_regions", { page, label, regions }),
  setMask: (page: number, png: string) => invoke<void>("set_mask", { page, png }),
  undo: (redo: boolean) => invoke<[number, string] | null>("undo", { redo }),
  undoState: () => invoke<{ undo: string | null; redo: string | null }>("undo_state"),
  run: (req: { pages?: number[] | null; from?: Stage | null; until?: Stage | null; letter_only?: boolean }) =>
    invoke<Summary>("run_pipeline", { req }),
  cancel: () => invoke<void>("cancel"),
  retranslate: (page: number, region: number) => invoke<string>("retranslate", { page, region }),
  plan: (profile: Profile) => invoke<Plan>("plan", { profile }),
  setProjectProfile: (profile: Profile) => invoke<void>("set_project_profile", { profile }),
  exportProject: (format: ExportFormat, dest: string, options?: ExportOptions) =>
    invoke<{ pages: number; originals: number[]; path: string; chapters: number }>("export_project", { format, dest, options }),
  findChapters: (inputs: string[]) => invoke<number>("find_chapters", { inputs }),
  glossary: () => invoke<Term[]>("glossary"),
  setGlossary: (terms: Term[]) => invoke<void>("set_glossary", { terms }),
  characters: () => invoke<Character[]>("characters"),
  setCharacters: (characters: Character[]) => invoke<void>("set_characters", { characters }),
  appSettings: () => invoke<AppSettings>("app_settings"),
  setAppSettings: (settings: AppSettings) => invoke<void>("set_app_settings", { settings }),
  storyState: () => invoke<StoryState>("story_state"),
  setStoryNotes: (summary: string, synopsis: string) =>
    invoke<StoryState["notes"]>("set_story_notes", { summary, synopsis }),
  /** Who is a "woman", a "man" or "unknown", by their names in the original. */
  settlePeople: (who: [string, Gender][]) => invoke<void>("settle_people", { who }),
  checkStory: (req: { units?: number[] | null; again?: boolean; notes_only?: boolean }) =>
    invoke<StorySummary>("check_story", { req }),
  storySuggestions: () => invoke<Suggestion[]>("story_suggestions"),
  useSuggestions: (items: [number, string][]) => invoke<number[]>("use_suggestions", { items }),
  keepLine: (line: number) => invoke<void>("keep_line", { line }),
  readSynopsis: (path: string) => invoke<string>("read_synopsis", { path }),
  suggestTerms: () => invoke<Term[]>("suggest_terms"),
  profiles: () => invoke<Profile[]>("profiles"),
  starterNames: () => invoke<string[]>("starter_names"),
  saveProfile: (profile: Profile) => invoke<void>("save_profile", { profile }),
  deleteProfile: (name: string) => invoke<void>("delete_profile", { name }),
  fonts: () => invoke<string[]>("fonts"),
  models: () => invoke<ModelView[]>("models"),
  downloadModel: (id: string) => invoke<void>("download_model", { id }),
  verifyModel: (id: string) => invoke<void>("verify_model", { id }),
  deleteModel: (id: string) => invoke<void>("delete_model", { id }),
  keyExists: (reference: string) => invoke<boolean>("key_exists", { reference }),
  setKey: (reference: string, value: string) => invoke<void>("set_key", { reference, value }),
};

/** Address of a picture in the open project, served by the app's own protocol. */
export function projectFile(folder: string, seq: number, ext = "png", version = ""): string {
  const file = `${folder}/${String(seq).padStart(4, "0")}.${ext}`;
  const base = navigator.userAgent.includes("Windows") ? "http://mtl.localhost/" : "mtl://localhost/";
  return `${base}${file}${version ? `?v=${version}` : ""}`;
}

/** A novel's picture, served by the app's own protocol. */
export function novelImage(file: string): string {
  const base = navigator.userAgent.includes("Windows") ? "http://mtl.localhost/" : "mtl://localhost/";
  return `${base}images/${file}`;
}

export function pageImage(p: PageInfo): string {
  const [folder, file] = p.image.split("/");
  const [stem, ext] = file.split(".");
  // AVIF originals are shown through their decoded copy.
  return projectFile(folder, Number(stem), ext, p.version);
}

export function size(bytes: number): string {
  return bytes >= 1 << 30 ? `${(bytes / (1 << 30)).toFixed(1)} GB` : `${Math.max(1, Math.round(bytes / (1 << 20)))} MB`;
}

/** What the user agrees to before a model is downloaded. */
export function downloadPrompt(m: ModelView): string {
  return `Download ${m.name}?\n\nSize: ${size(m.size)}\nFrom: ${[...new Set(m.hosts)].join(", ")}\nLicence: ${m.license}\n${m.license_url}${m.note ? `\n\n${m.note}` : ""}\n\nBy downloading, you agree to this licence. Each file is checked against its pinned SHA-256 and inspected before use.`;
}

export function message(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}
