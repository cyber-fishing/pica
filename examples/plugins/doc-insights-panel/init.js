// External Pica PsychoScript plugin: Document Insights Panel (@rune/ui + hot reload)
const ui = require("@rune/ui");

let maxLevel = 6;
let compact = false;
let interactions = 0;

function readActiveInsights() {
  const ctx = JSON.parse(__pica("editor.get_context", "{}"));
  if (!ctx || !ctx.path) {
    return {
      path: null,
      revision: 0,
      headings: [],
      diagnostics: [],
    };
  }
  const outline = JSON.parse(
    __pica("doc.outline", JSON.stringify({ path: ctx.path })),
  );
  const diag = JSON.parse(
    __pica("doc.diagnostics", JSON.stringify({ path: ctx.path })),
  );
  return {
    path: ctx.path,
    revision: ctx.revision || 0,
    headings: outline.headings || [],
    diagnostics: diag.diagnostics || [],
  };
}

module.exports = {
  saveHotState() {
    return { maxLevel, compact, interactions };
  },

  loadHotState(saved) {
    if (saved && typeof saved === "object") {
      if (typeof saved.maxLevel === "number") maxLevel = saved.maxLevel;
      if (typeof saved.compact === "boolean") compact = saved.compact;
      if (typeof saved.interactions === "number") interactions = saved.interactions;
    }
  },

  getState() {
    return { maxLevel, compact, interactions };
  },

  setFilter(level) {
    maxLevel = level;
    interactions += 1;
    return { maxLevel, interactions };
  },

  render() {
    const info = readActiveInsights();
    const visibleHeadings = info.headings.filter((h) => h.level <= maxLevel);
    const diagTone = info.diagnostics.length > 0 ? "warning" : "success";

    const headingRows =
      visibleHeadings.length > 0
        ? visibleHeadings.slice(0, compact ? 4 : 12).map((h, idx) =>
            ui.keyValue({
              key: `H${h.level} · #${idx + 1}`,
              value: h.text,
              tone: h.level === 1 ? "accent" : "default",
            }),
          )
        : [ui.text("No headings match the current filter.", { color: "text-secondary" })];

    return ui.col({ key: "doc-insights-root", w: "full", gap: 8 }, [
      ui.card(
        {
          key: "doc-insights-summary",
          title: info.path || "No active document",
          subtitle: `Revision ${info.revision} · Max H${maxLevel}`,
          badge: `${visibleHeadings.length} headings`,
          tone: "accent",
        },
        [
          ui.row({ gap: 6 }, [
            ui.badge({
              label: `${info.diagnostics.length} diagnostics`,
              tone: diagTone,
            }),
            ui.badge({
              label: compact ? "Compact" : "Detailed",
              tone: "muted",
            }),
          ]),
          ui.row({ gap: 6 }, [
            ui.button({
              key: "doc-insights-filter-btn",
              label: maxLevel === 6 ? "Top H1-H2" : "All H1-H6",
              tone: "accent",
              onPress() {
                maxLevel = maxLevel === 6 ? 2 : 6;
                interactions += 1;
                __print(`[doc-insights] filter maxLevel=${maxLevel}`);
              },
            }),
            ui.button({
              key: "doc-insights-compact-btn",
              label: compact ? "Expand" : "Compact",
              tone: "neutral",
              onPress() {
                compact = !compact;
                interactions += 1;
              },
            }),
          ]),
          ui.divider({}),
          ...headingRows,
        ],
      ),
    ]);
  },
};
