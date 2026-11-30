import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { cn } from "@/lib/utils";

// Compact, safe Markdown renderer (used for to-do notes; reusable elsewhere).
// react-markdown never uses dangerouslySetInnerHTML, so agent/user-authored
// content can't inject HTML into the privileged app webview. remark-gfm adds
// tables, strikethrough, and `- [ ]` task lists.
export function Markdown({ children, className }: { children: string; className?: string }) {
  return (
    <div className={cn("text-[12px] leading-relaxed text-foreground/90", className)}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          a: (props) => (
            <a
              {...props}
              target="_blank"
              rel="noopener noreferrer"
              className="text-primary underline underline-offset-2"
            />
          ),
          p: (props) => <p {...props} className="my-1 first:mt-0 last:mb-0" />,
          ul: (props) => <ul {...props} className="my-1 ml-4 list-disc space-y-0.5" />,
          ol: (props) => <ol {...props} className="my-1 ml-4 list-decimal space-y-0.5" />,
          li: (props) => <li {...props} className="pl-0.5 marker:text-muted-foreground" />,
          h1: (props) => <h1 {...props} className="mb-1 mt-1 text-[14px] font-semibold first:mt-0" />,
          h2: (props) => <h2 {...props} className="mb-1 mt-1 text-[13px] font-semibold first:mt-0" />,
          h3: (props) => <h3 {...props} className="mb-0.5 mt-1 text-[12.5px] font-semibold first:mt-0" />,
          blockquote: (props) => (
            <blockquote {...props} className="my-1 border-l-2 border-border pl-2 text-muted-foreground" />
          ),
          pre: (props) => (
            <pre {...props} className="my-1 overflow-x-auto rounded bg-muted p-2 font-mono text-[11px]" />
          ),
          // Inline code gets a pill; fenced code (has a language-* class) sits in
          // <pre> above, so it shouldn't double up the background.
          code: ({ className: c, ...props }) =>
            c ? (
              <code className={cn(c, "font-mono text-[11px]")} {...props} />
            ) : (
              <code className="rounded bg-muted px-1 py-0.5 font-mono text-[11px]" {...props} />
            ),
          input: (props) => <input {...props} disabled className="mr-1 align-middle" />,
          hr: (props) => <hr {...props} className="my-2 border-border" />,
        }}
      >
        {children}
      </ReactMarkdown>
    </div>
  );
}
