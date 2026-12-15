// A table that sorts by a header click, filters once it is long, keeps its
// header in view, and highlights the row under the pointer.

import { useMemo, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import type { StageTable } from "@/lib/stage";
import { TABLE_FILTER_MIN, filterRows, nextSort, numericColumns, sortRows, type TableSort } from "@/lib/stageView";
import { cn } from "@/lib/utils";

export function TableView({ table, tall }: { table: StageTable; tall?: boolean }) {
  const [sort, setSort] = useState<TableSort>(null);
  const [query, setQuery] = useState("");
  const numeric = useMemo(() => numericColumns(table.columns, table.rows), [table]);
  const rows = useMemo(() => sortRows(filterRows(table.rows, query), sort), [table.rows, query, sort]);
  const filterable = table.rows.length > TABLE_FILTER_MIN;
  return (
    <div className={cn("flex min-h-0 flex-col gap-2", tall && "max-h-full")}>
      {filterable && (
        <div className="flex shrink-0 items-center gap-2">
          <div className="relative w-full max-w-60">
            <Icon icon={Icons.search} size={13} className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-muted-foreground" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Filter rows"
              aria-label="Filter rows"
              className="w-full rounded-md border border-border bg-transparent py-1 pl-7 pr-2 text-[12.5px] text-foreground outline-none placeholder:text-muted-foreground"
            />
          </div>
          <span className="shrink-0 text-[12px] tabular-nums text-muted-foreground">
            {query.trim() ? `${rows.length} of ${table.rows.length} rows` : `${table.rows.length} rows`}
          </span>
        </div>
      )}
      <div className={cn("min-h-0 overflow-auto rounded-lg border border-border", !tall && "max-h-[360px]")}>
        <table className="w-full border-separate border-spacing-0 text-left text-[13px]">
          <thead>
            <tr>
              {table.columns.map((c, i) => {
                const on = sort?.col === i;
                return (
                  <th
                    key={i}
                    scope="col"
                    aria-sort={on ? (sort!.dir === "asc" ? "ascending" : "descending") : "none"}
                    className="sticky top-0 z-[1] border-b border-border bg-background p-0 font-medium text-muted-foreground"
                  >
                    <button
                      type="button"
                      onClick={() => setSort((s) => nextSort(s, i))}
                      title={on ? (sort!.dir === "asc" ? "Sorted ascending" : "Sorted descending") : "Sort"}
                      className={cn(
                        "flex w-full items-center gap-1 px-2.5 py-1.5 text-left transition-colors hover:text-foreground",
                        numeric[i] && "justify-end text-right",
                        on && "text-foreground",
                      )}
                    >
                      <span className="truncate">{c}</span>
                      <Icon
                        icon={Icons.chevronDown}
                        size={12}
                        className={cn(
                          "shrink-0 transition-transform",
                          !on && "opacity-0",
                          on && sort!.dir === "asc" && "rotate-180",
                        )}
                      />
                    </button>
                  </th>
                );
              })}
            </tr>
          </thead>
          <tbody>
            {rows.map((row, i) => (
              <tr key={i} className="transition-colors hover:bg-muted/70">
                {row.map((cell, j) => (
                  <td
                    key={j}
                    className={cn(
                      "border-b border-border px-2.5 py-1.5 text-foreground",
                      i === rows.length - 1 && "border-b-0",
                      numeric[j] && "text-right tabular-nums",
                    )}
                  >
                    {cell}
                  </td>
                ))}
              </tr>
            ))}
            {!rows.length && (
              <tr>
                <td colSpan={table.columns.length} className="px-2.5 py-3 text-center text-[12.5px] text-muted-foreground">
                  No rows match.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
