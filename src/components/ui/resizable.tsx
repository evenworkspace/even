import { useEffect, useRef } from "react";
import * as ResizablePrimitive from "react-resizable-panels";

import { cn } from "@/lib/utils";
import { Icon, Icons } from "@/components/icons";
import { pushOverlay, type OverlayHandle } from "@/lib/overlay";
import { setDividerDragging } from "@/lib/termSize";

const ResizablePanelGroup = ({
  className,
  ...props
}: React.ComponentProps<typeof ResizablePrimitive.PanelGroup>) => (
  <ResizablePrimitive.PanelGroup
    className={cn("flex h-full w-full data-[panel-group-direction=vertical]:flex-col", className)}
    {...props}
  />
);

const ResizablePanel = ResizablePrimitive.Panel;

const ResizableHandle = ({
  withHandle,
  className,
  onDragging,
  ...props
}: React.ComponentProps<typeof ResizablePrimitive.PanelResizeHandle> & {
  withHandle?: boolean;
}) => {
  // While a divider is dragged, the panels reflow and a native webview's edge
  // (browser / app) slides under the cursor. Native webviews are real OS layers
  // ABOVE the DOM, so once the cursor crosses one it swallows the pointer events
  // that react-resizable-panels listens for on the document, so the drag freezes
  // mid-resize (it "locks in a weird state", worse at higher zoom where the
  // reflow lags). Register a full-screen overlay for the duration of the drag:
  // it hides every native webview, so the DOM keeps receiving pointer events and
  // the resize tracks the cursor smoothly. The webviews reappear on release.
  // Terminals hold their size for the drag and fit once on release (see
  // termSize.ts); the shield doubles as this handle's "dragging" flag.
  const shield = useRef<OverlayHandle | null>(null);
  // If the handle unmounts mid-drag (e.g. a column closes), release the shield so
  // the native webviews aren't left hidden forever.
  useEffect(
    () => () => {
      if (shield.current) setDividerDragging(false);
      shield.current?.release();
    },
    []
  );
  return (
  <ResizablePrimitive.PanelResizeHandle
    onDragging={(isDragging) => {
      if (isDragging) {
        if (!shield.current) {
          shield.current = pushOverlay(null, false);
          setDividerDragging(true);
        }
      } else if (shield.current) {
        shield.current.release();
        shield.current = null;
        setDividerDragging(false);
      }
      onDragging?.(isDragging);
    }}
    className={cn(
      "relative flex w-px items-center justify-center bg-border transition-colors data-[resize-handle-state=hover]:bg-primary/60 data-[resize-handle-state=drag]:bg-primary focus-visible:outline-none data-[panel-group-direction=vertical]:h-px data-[panel-group-direction=vertical]:w-full",
      className
    )}
    {...props}
  >
    {withHandle && (
      <div className="z-10 flex h-5 w-3 items-center justify-center rounded-sm border-[length:var(--border-width)] border-border bg-card">
        <Icon icon={Icons.grip} size={10} className="text-muted-foreground" />
      </div>
    )}
  </ResizablePrimitive.PanelResizeHandle>
  );
};

export { ResizablePanelGroup, ResizablePanel, ResizableHandle };
