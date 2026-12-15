import { useSyncExternalStore } from "react";
import { HugeiconsIcon } from "@hugeicons/react";
import { Icon as IconifyIcon, addIcon } from "@iconify/react";
import { getActiveIconSet, onThemeChange } from "@/lib/themes/engine";
import { iconifyId } from "@/lib/themes/icon-map";
import { ICON_DATA } from "@/lib/themes/icon-data";
import type { IconSet } from "@/lib/themes/types";
import {
  SidebarLeft01Icon,
  SidebarRight01Icon,
  LayoutTwoColumnIcon,
  LayoutTwoRowIcon,
  GitBranchIcon,
  MinusSignIcon,
  PlusSignIcon,
  Search01Icon,
  Settings01Icon,
  Folder01Icon,
  FolderOpenIcon,
  FolderAddIcon,
  AiBrain01Icon,
  Clock01Icon,
  Message01Icon,
  TaskDone01Icon,
  RecordIcon,
  SourceCodeIcon,
  DragDropVerticalIcon,
  PinIcon,
  Home01Icon,
  ArrowRight01Icon,
  ArrowDown01Icon,
  PencilEdit01Icon,
  ArrowLeft01Icon,
  Cancel01Icon,
  Globe02Icon,
  RefreshIcon,
  ScreenRotationIcon,
  Unlink02Icon,
  Maximize01Icon,
  Minimize01Icon,
  ArrowUpRight01Icon,
  LinkSquare02Icon,
  DashboardSquare01Icon,
  ComputerTerminal01Icon,
  VolumeMute01Icon,
  VolumeHighIcon,
  Layout01Icon,
  KeyboardIcon,
  Tick01Icon,
  Sun03Icon,
  Moon02Icon,
  ComputerIcon,
  PuzzleIcon,
  Plug01Icon,
  Mortarboard01Icon,
  Bookmark02Icon,
  CollectionsBookmarkIcon,
  Key01Icon,
  StarIcon,
  Download01Icon,
  Attachment01Icon,
  BubbleChatAddIcon,
  BubbleChatIcon,
  Robot01Icon,
  PictureInPictureExitIcon,
  PictureInPictureOnIcon,
  Copy01Icon,
  PlayIcon,
  PauseIcon,
  InformationCircleIcon,
  CommandIcon,
  Delete02Icon,
  EyeIcon,
  EyeOffIcon,
  ColorsIcon,
  SparklesIcon,
  AlarmClockIcon,
  Target02Icon,
  Building03Icon,
  ArrowUp02Icon,
  StopIcon,
  CheckmarkCircle02Icon,
  Mail01Icon,
  BulbIcon,
  UserGroupIcon,
  Presentation01Icon,
  Image01Icon,
  Note01Icon,
  CodeIcon,
  Analytics01Icon,
  CheckListIcon,
  DashboardSpeed01Icon,
  TimelineIcon,
  ListViewIcon,
  GitCompareIcon,
  FileEditIcon,
  Link01Icon,
  BrowserIcon,
  PieChartIcon,
  LayoutTable01Icon,
  ChartLineData01Icon,
} from "@hugeicons/core-free-icons";

// Register the bundled theme icons (icon-data.ts) with Iconify so non-hugeicons
// sets render fully OFFLINE. Without this, @iconify/react fetches each icon from
// the network on demand, so themed icons vanished with no internet. Runs once at
// module import, before any <Icon> mounts.
for (const [name, data] of Object.entries(ICON_DATA)) addIcon(name, data);

// Semantic icon registry — swap the right-hand side to re-theme the whole app.
export const Icons = {
  panelLeft: SidebarLeft01Icon,
  panelRight: SidebarRight01Icon,
  splitLR: LayoutTwoColumnIcon,
  splitTB: LayoutTwoRowIcon,
  splitWorktree: GitBranchIcon,
  fontMinus: MinusSignIcon,
  fontPlus: PlusSignIcon,
  threadNew: PlusSignIcon,
  search: Search01Icon,
  settings: Settings01Icon,
  folder: Folder01Icon,
  folderOpen: FolderOpenIcon,
  folderAdd: FolderAddIcon,
  agents: AiBrain01Icon,
  codingAgents: Robot01Icon,
  brain: AiBrain01Icon,
  sessions: Clock01Icon,
  board: Message01Icon,
  todo: TaskDone01Icon,
  dot: RecordIcon,
  fileCode: SourceCodeIcon,
  grip: DragDropVerticalIcon,
  pin: PinIcon,
  attach: Attachment01Icon,
  attachAdd: PlusSignIcon,
  chatNew: BubbleChatAddIcon,
  chat: BubbleChatIcon,
  detach: PictureInPictureOnIcon,
  attachBack: PictureInPictureExitIcon,
  home: Home01Icon,
  chevron: ArrowRight01Icon,
  chevronRight: ArrowRight01Icon,
  chevronDown: ArrowDown01Icon,
  folderPlus: FolderAddIcon,
  edit: PencilEdit01Icon,
  close: Cancel01Icon,
  globe: Globe02Icon,
  back: ArrowLeft01Icon,
  forward: ArrowRight01Icon,
  reload: RefreshIcon,
  rotate: ScreenRotationIcon,
  unlink: Unlink02Icon,
  maximize: Maximize01Icon,
  minimize: Minimize01Icon,
  external: ArrowUpRight01Icon,
  openExternal: LinkSquare02Icon,
  apps: DashboardSquare01Icon,
  terminal: ComputerTerminal01Icon,
  mute: VolumeMute01Icon,
  volume: VolumeHighIcon,
  layouts: Layout01Icon,
  keyboard: KeyboardIcon,
  info: InformationCircleIcon,
  command: CommandIcon,
  trash: Delete02Icon,
  eye: EyeIcon,
  eyeOff: EyeOffIcon,
  check: Tick01Icon,
  sun: Sun03Icon,
  moon: Moon02Icon,
  system: ComputerIcon,
  mcp: PuzzleIcon,
  integrations: Plug01Icon,
  skill: Mortarboard01Icon,
  bookmark: Bookmark02Icon,
  bookmarkFilled: Bookmark02Icon,
  bookmarks: CollectionsBookmarkIcon,
  key: Key01Icon,
  star: StarIcon,
  download: Download01Icon,
  copy: Copy01Icon,
  play: PlayIcon,
  pause: PauseIcon,
  palette: ColorsIcon,
  assistant: SparklesIcon,
  workspace: DashboardSquare01Icon,
  routine: AlarmClockIcon,
  mission: Target02Icon,
  company: Building03Icon,
  send: ArrowUp02Icon,
  stop: StopIcon,
  confirm: CheckmarkCircle02Icon,
  mail: Mail01Icon,
  idea: BulbIcon,
  team: UserGroupIcon,
  stage: Presentation01Icon,
  image: Image01Icon,
  doc: Note01Icon,
  code: CodeIcon,
  stats: Analytics01Icon,
  checklist: CheckListIcon,
  progress: DashboardSpeed01Icon,
  timeline: TimelineIcon,
  list: ListViewIcon,
  diff: GitCompareIcon,
  form: FileEditIcon,
  link: Link01Icon,
  embed: BrowserIcon,
  pie: PieChartIcon,
  table: LayoutTable01Icon,
  chart: ChartLineData01Icon,
} as const;

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type IconKind = any;

// Reverse lookup from a hugeicons icon-data reference back to its semantic name,
// so themes can swap the icon SYSTEM without any call site changing (callers
// still pass `Icons.settings`). Built once from the registry above.
const DATA_TO_NAME = new Map<unknown, string>(Object.entries(Icons).map(([k, v]) => [v, k]));

// Re-render every Icon when the active theme's icon set changes.
function subscribeIconSet(cb: () => void) {
  return onThemeChange(() => cb());
}
function useActiveIconSet(): IconSet {
  return useSyncExternalStore<IconSet>(subscribeIconSet, getActiveIconSet, () => "hugeicons");
}

export function Icon({
  icon,
  size = 16,
  className,
  strokeWidth = 1.8,
}: {
  icon: IconKind;
  size?: number;
  className?: string;
  strokeWidth?: number;
}) {
  const set = useActiveIconSet();
  // Non-default themes render the matching icon from their icon system via
  // Iconify; anything the set doesn't map falls through to the hugeicons icon.
  if (set !== "hugeicons") {
    const name = DATA_TO_NAME.get(icon);
    const id = name ? iconifyId(name, set) : null;
    if (id) return <IconifyIcon icon={id} width={size} height={size} className={className} />;
  }
  // Defensive: a missing/renamed icon would otherwise throw inside HugeiconsIcon
  // ([...undefined]) and blank the whole app. Degrade to nothing instead.
  if (!Array.isArray(icon)) return null;
  return <HugeiconsIcon icon={icon} size={size} className={className} strokeWidth={strokeWidth} />;
}
