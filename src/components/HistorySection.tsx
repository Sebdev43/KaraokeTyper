import { listen } from "@tauri-apps/api/event";
import { confirm } from "@tauri-apps/plugin-dialog";
import { Copy, History as HistoryIcon, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { commands, type HistoryView } from "@/bindings";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { useI18nStore, useT } from "@/i18n";
import { cn } from "@/lib/utils";

/**
 * Local transcription history. Applied immediately (not on "Save"): it is data,
 * not a setting, and a text being recovered should not wait for the window to close.
 */
export function HistorySection() {
  const t = useT();
  const language = useI18nStore((s) => s.language);
  const [view, setView] = useState<HistoryView | null>(null);
  const [status, setStatus] = useState<{
    text: string;
    isError: boolean;
  } | null>(null);

  const refresh = useCallback(() => {
    void commands.getHistory().then(setView);
  }, []);

  useEffect(() => {
    refresh();
    const unlisten = listen("history-changed", refresh);
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, [refresh]);

  const report = (result: { status: "ok" } | { status: "error"; error: string }, ok: string) => {
    setStatus(
      result.status === "ok"
        ? { text: ok, isError: false }
        : { text: t.history.failed(result.error), isError: true },
    );
  };

  const toggle = async (enabled: boolean) => {
    if (!enabled && (view?.entries.length ?? 0) > 0) {
      const confirmed = await confirm(t.history.disableConfirm, {
        title: t.history.title,
        kind: "warning",
      });
      if (!confirmed) return;
    }
    const result = await commands.setHistoryEnabled(enabled);
    report(result, enabled ? t.history.enabledNow : t.history.disabledNow);
    refresh();
  };

  const copy = async (id: number) => {
    report(await commands.copyHistoryEntry(id), t.history.copied);
  };

  const remove = async (id: number) => {
    report(await commands.deleteHistoryEntry(id), t.history.deleted);
    refresh();
  };

  const clearAll = async () => {
    const confirmed = await confirm(t.history.clearConfirm, {
      title: t.history.title,
      kind: "warning",
    });
    if (!confirmed) return;
    report(await commands.clearHistory(), t.history.cleared);
    refresh();
  };

  const formatDate = (ms: number) =>
    new Date(ms).toLocaleString(language, {
      dateStyle: "short",
      timeStyle: "short",
    });

  const entries = view?.entries ?? [];

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-lg">
          <HistoryIcon className="h-5 w-5 text-muted-foreground" />
          {t.history.title}
        </CardTitle>
      </CardHeader>
      <CardContent className="space-y-4">
        <div className="flex items-center justify-between gap-4">
          <div className="space-y-1">
            <Label htmlFor="history-enabled">{t.history.keep}</Label>
            <p className="text-sm text-muted-foreground">{t.history.keepHelp}</p>
          </div>
          <Switch
            id="history-enabled"
            checked={view?.enabled ?? true}
            disabled={view === null}
            onCheckedChange={(enabled) => void toggle(enabled)}
          />
        </div>

        {view?.enabled && (
          <>
            {entries.length === 0 ? (
              <p className="text-sm text-muted-foreground">{t.history.empty}</p>
            ) : (
              <ul className="space-y-2" aria-label={t.history.title}>
                {entries.map((entry) => (
                  <li
                    key={entry.id}
                    className="flex items-start gap-2 rounded-md border border-border p-3"
                  >
                    <div className="min-w-0 flex-1 space-y-1">
                      <p className="text-xs text-muted-foreground tabular-nums">
                        {formatDate(entry.created_at_ms)}
                      </p>
                      <p className="text-sm break-words select-text">{entry.text}</p>
                    </div>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-8 w-8 shrink-0"
                      onClick={() => void copy(entry.id)}
                      aria-label={t.history.copy}
                      title={t.history.copy}
                    >
                      <Copy className="h-4 w-4" />
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-8 w-8 shrink-0"
                      onClick={() => void remove(entry.id)}
                      aria-label={t.history.delete}
                      title={t.history.delete}
                    >
                      <Trash2 className="h-4 w-4" />
                    </Button>
                  </li>
                ))}
              </ul>
            )}
            <div className="flex items-center justify-between gap-4">
              <output
                aria-live="polite"
                className={cn(
                  "text-sm",
                  status?.isError ? "text-destructive" : "text-muted-foreground",
                )}
              >
                {status?.text}
              </output>
              <Button
                variant="outline"
                size="sm"
                onClick={() => void clearAll()}
                disabled={entries.length === 0}
              >
                <Trash2 className="h-4 w-4 mr-1" />
                {t.history.clearAll}
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
