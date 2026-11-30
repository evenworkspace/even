import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Icon, Icons } from "@/components/icons";
import {
  allThemes,
  getActiveIconSet,
  loadActiveThemeId,
  onThemeChange,
  setActiveTheme,
} from "@/lib/themes/engine";
import { applyMode, loadMode, type ThemeMode } from "@/lib/theme";
import { ThemePicker } from "@/components/ThemePicker";

// DEV-only harness (main.tsx gates it behind ?themedemo) to verify a theme
// restyles every kind of surface. Not shipped in the app UI.
export function ThemeDemo() {
  const [active, setActive] = useState(loadActiveThemeId);
  const [iconSet, setIconSet] = useState(getActiveIconSet());
  const [mode, setMode] = useState<ThemeMode>(loadMode());
  const [pickerOpen, setPickerOpen] = useState(false);
  useEffect(() => onThemeChange((d) => { setActive(d.themeId); setIconSet(d.iconSet); }), []);

  return (
    <div className="min-h-screen bg-background p-6 text-foreground">
      <div className="mx-auto max-w-5xl space-y-6">
        <header className="flex items-center justify-between">
          <div>
            <h1 className="text-2xl font-bold" style={{ fontFamily: "var(--ui-font-display)" }}>
              Even theme demo
            </h1>
            <p className="text-sm text-muted-foreground">
              Active: <b>{active}</b> · icons: <b>{iconSet}</b> · radius driven by --radius · font by --ui-font-sans
            </p>
          </div>
          <div className="flex gap-1">
            {(["light", "dark", "system"] as ThemeMode[]).map((m) => (
              <button
                key={m}
                onClick={() => { setMode(m); applyMode(m); }}
                className={"rounded-md border px-2 py-1 text-xs " + (mode === m ? "border-primary text-primary" : "border-border text-muted-foreground")}
              >
                {m}
              </button>
            ))}
          </div>
        </header>

        <div>
          <button
            data-open-picker
            onClick={() => setPickerOpen(true)}
            className="mb-3 rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:bg-primary/90"
          >
            Open Themes dialog (real ThemePicker)
          </button>
        </div>

        <div className="flex flex-wrap gap-2">
          {allThemes().map((t) => (
            <button
              key={t.id}
              data-theme-btn={t.id}
              onClick={() => setActiveTheme(t.id)}
              className={"rounded-md border px-2.5 py-1 text-xs " + (active === t.id ? "border-primary bg-primary/10 text-primary" : "border-border hover:bg-accent")}
            >
              {t.name}
            </button>
          ))}
        </div>

        <section className="grid grid-cols-1 gap-4 md:grid-cols-2">
          <div className="rounded-xl border border-border bg-card p-5 text-card-foreground">
            <h2 className="mb-3 text-sm font-semibold">Buttons & shape</h2>
            <div className="flex flex-wrap gap-2">
              <Button>Primary</Button>
              <Button variant="secondary">Secondary</Button>
              <Button variant="outline">Outline</Button>
              <Button variant="ghost">Ghost</Button>
              <Button variant="destructive">Delete</Button>
            </div>
            <div className="mt-3 flex flex-wrap gap-2">
              <Button size="sm">sm</Button>
              <Button size="lg">lg</Button>
              <Button size="icon" aria-label="settings"><Icon icon={Icons.settings} size={16} /></Button>
            </div>
          </div>

          <div className="rounded-xl border border-border bg-card p-5 text-card-foreground">
            <h2 className="mb-3 text-sm font-semibold">Status & badges</h2>
            <div className="flex flex-wrap items-center gap-3">
              <span className="flex items-center gap-1.5 text-xs"><span className="h-2 w-2 rounded-full bg-success" /> running</span>
              <span className="flex items-center gap-1.5 text-xs"><span className="h-2 w-2 rounded-full bg-warning" /> pending</span>
              <span className="flex items-center gap-1.5 text-xs"><span className="h-2 w-2 rounded-full bg-info" /> info</span>
              <span className="flex items-center gap-1.5 text-xs"><span className="h-2 w-2 rounded-full bg-destructive" /> failed</span>
            </div>
            <div className="mt-3 flex flex-wrap gap-2">
              <Badge>Default</Badge>
              <Badge variant="secondary">Secondary</Badge>
              <Badge variant="outline">Outline</Badge>
              <Badge variant="destructive">Error</Badge>
            </div>
          </div>

          <div className="rounded-xl border border-border bg-card p-5 text-card-foreground">
            <h2 className="mb-3 text-sm font-semibold">Inputs</h2>
            <div className="space-y-2">
              <Input placeholder="Search the workspace…" />
              <Select defaultValue="opus">
                <SelectTrigger className="w-full"><SelectValue /></SelectTrigger>
                <SelectContent>
                  <SelectItem value="opus">Claude Opus 4.8</SelectItem>
                  <SelectItem value="sonnet">Claude Sonnet 4.6</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>

          <div className="rounded-xl border border-border bg-card p-5 text-card-foreground">
            <h2 className="mb-3 text-sm font-semibold">Icon system</h2>
            <div className="flex flex-wrap gap-3 text-foreground">
              {(["settings", "search", "folder", "terminal", "agents", "globe", "star", "trash", "download", "palette", "sun", "moon", "check", "close", "splitWorktree", "keyboard"] as const).map((k) => (
                <Icon key={k} icon={Icons[k]} size={20} />
              ))}
            </div>
          </div>

          <div className="rounded-xl border border-border bg-card p-5 text-card-foreground">
            <h2 className="mb-3 text-sm font-semibold">Elevation & shape</h2>
            <div className="flex flex-wrap items-center gap-4">
              <div className="rounded-lg border border-border bg-popover px-4 py-3 text-xs shadow-xl">shadow xl</div>
              <div className="rounded-lg border border-border bg-popover px-4 py-3 text-xs shadow-md">shadow md</div>
              <div className="rounded-lg border border-border bg-popover px-4 py-3 text-xs shadow-sm">shadow sm</div>
            </div>
          </div>

          <div className="rounded-xl border border-border bg-card p-5 text-card-foreground">
            <h2 className="mb-3 text-sm font-semibold">Tabs & type</h2>
            <Tabs defaultValue="a">
              <TabsList>
                <TabsTrigger value="a">Terminal</TabsTrigger>
                <TabsTrigger value="b">Editor</TabsTrigger>
                <TabsTrigger value="c">Git</TabsTrigger>
              </TabsList>
              <TabsContent value="a" className="pt-2 text-sm text-muted-foreground">
                The quick brown fox jumps over the lazy dog.
              </TabsContent>
              <TabsContent value="b" className="pt-2">
                <code className="font-mono text-xs">const even = "themeable";</code>
              </TabsContent>
              <TabsContent value="c" className="pt-2 text-sm">main · 3 changes</TabsContent>
            </Tabs>
          </div>
        </section>
      </div>
      <ThemePicker open={pickerOpen} onOpenChange={setPickerOpen} />
    </div>
  );
}
