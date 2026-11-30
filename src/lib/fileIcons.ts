// File-type icons + colors by extension, for the file tree + the Changes panel.
// Glyphs come straight from the icon library (not the shared Icons map) so this
// stays self-contained. Use:
//   <Icon icon={iconForFile(name)} className={cn("shrink-0", colorForFile(name))} />
import {
  File01Icon,
  FileCodeIcon,
  FileBracesIcon,
  FileImageIcon,
  CssFile01Icon,
  FileScriptIcon,
  FileLockedIcon,
  FileZipIcon,
  FileMusicIcon,
  FileVideoIcon,
} from "@hugeicons/core-free-icons";
import { basename } from "@/lib/paths";

function parse(nameOrPath: string): { name: string; ext: string; isLock: boolean } {
  const name = basename(nameOrPath).toLowerCase();
  const isLock = name.endsWith(".lock") || name === "cargo.lock" || name.endsWith("-lock.json");
  const ext = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1) : "";
  return { name, ext, isLock };
}

const CODE = new Set([
  "ts", "tsx", "js", "jsx", "mjs", "cjs", "rs", "py", "go", "java", "c", "h",
  "cpp", "cc", "hpp", "rb", "php", "swift", "kt", "kts", "scala", "lua", "dart",
  "vue", "svelte", "sql", "graphql", "gql", "ex", "exs", "hs", "ml", "m", "mm",
  "html", "htm", "astro",
]);
const BRACES = new Set(["json", "jsonc", "yaml", "yml", "toml", "xml", "plist", "ron"]);
const IMAGE = new Set(["png", "jpg", "jpeg", "gif", "svg", "webp", "ico", "bmp", "avif", "icns"]);
const STYLE = new Set(["css", "scss", "sass", "less"]);
const SCRIPT = new Set(["sh", "bash", "zsh", "fish", "ps1", "bat", "cmd"]);
const ARCHIVE = new Set(["zip", "tar", "gz", "tgz", "rar", "7z", "bz2", "xz"]);
const AUDIO = new Set(["mp3", "wav", "flac", "aac", "ogg", "m4a"]);
const VIDEO = new Set(["mp4", "mov", "avi", "mkv", "webm", "m4v"]);

/** Pick a file-type glyph from a file name or path. */
export function iconForFile(nameOrPath: string) {
  const { ext, isLock } = parse(nameOrPath);
  if (isLock) return FileLockedIcon;
  if (CODE.has(ext)) return FileCodeIcon;
  if (BRACES.has(ext)) return FileBracesIcon;
  if (IMAGE.has(ext)) return FileImageIcon;
  if (STYLE.has(ext)) return CssFile01Icon;
  if (SCRIPT.has(ext)) return FileScriptIcon;
  if (ARCHIVE.has(ext)) return FileZipIcon;
  if (AUDIO.has(ext)) return FileMusicIcon;
  if (VIDEO.has(ext)) return FileVideoIcon;
  return File01Icon;
}

/** A tailwind text color class per file type (à la VS Code's file icons). */
export function colorForFile(nameOrPath: string): string {
  const { ext, isLock } = parse(nameOrPath);
  if (isLock) return "text-muted-foreground";
  switch (ext) {
    case "ts":
    case "tsx":
      return "text-blue-400";
    case "js":
    case "jsx":
    case "mjs":
    case "cjs":
      return "text-yellow-400";
    case "rs":
      return "text-orange-400";
    case "py":
      return "text-sky-400";
    case "go":
      return "text-cyan-400";
    case "rb":
      return "text-red-400";
    case "php":
      return "text-indigo-400";
    case "java":
    case "kt":
    case "kts":
    case "scala":
      return "text-orange-300";
    case "swift":
      return "text-orange-400";
    case "vue":
      return "text-emerald-400";
    case "svelte":
      return "text-orange-500";
    case "html":
    case "htm":
    case "astro":
      return "text-orange-400";
    case "json":
    case "jsonc":
      return "text-amber-300";
    case "yaml":
    case "yml":
    case "toml":
    case "xml":
    case "plist":
      return "text-amber-400";
    case "css":
    case "scss":
    case "sass":
    case "less":
      return "text-sky-400";
    case "md":
    case "mdx":
    case "markdown":
      return "text-blue-300";
    case "sh":
    case "bash":
    case "zsh":
    case "fish":
      return "text-green-400";
    default:
      if (IMAGE.has(ext)) return "text-purple-400";
      if (AUDIO.has(ext)) return "text-pink-400";
      if (VIDEO.has(ext)) return "text-rose-400";
      if (ARCHIVE.has(ext)) return "text-amber-500";
      return "text-muted-foreground";
  }
}
