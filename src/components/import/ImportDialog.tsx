import { AlertTriangle, CheckCircle2, FileAudio, FolderOpen, Loader2, X } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";
import { useImportStore } from "@/store/importStore";
import { formatDuration } from "@/utils/format";
import type { ScanIssue, ScanReport } from "@/types/music";

const MAX_LISTED = 100;

function Stat({ label, value, tone }: { label: string; value: number; tone?: "bad" }) {
  return (
    <div className="rounded-md bg-app px-3 py-3 text-center">
      <div
        className={`text-xl font-semibold tabular-nums ${tone === "bad" && value > 0 ? "text-danger" : ""}`}
      >
        {value.toLocaleString()}
      </div>
      <div className="mt-0.5 text-xs text-fg-dim">{label}</div>
    </div>
  );
}

function IssueList({ title, issues }: { title: string; issues: ScanIssue[] }) {
  if (issues.length === 0) return null;
  return (
    <div>
      <h3 className="mb-2 flex items-center gap-2 text-sm font-medium">
        <AlertTriangle className="h-4 w-4 text-danger" />
        {title} ({issues.length})
      </h3>
      <ul className="max-h-40 divide-y divide-line overflow-y-auto rounded-md bg-app text-xs">
        {issues.slice(0, MAX_LISTED).map((issue, i) => (
          <li key={`${issue.path}-${i}`} className="px-3 py-2" style={{ userSelect: "text" }}>
            <div className="truncate text-fg-dim" title={issue.path}>
              {issue.path}
            </div>
            <div className="mt-0.5 text-danger">{issue.message}</div>
          </li>
        ))}
        {issues.length > MAX_LISTED && (
          <li className="px-3 py-2 text-fg-faint">…and {issues.length - MAX_LISTED} more</li>
        )}
      </ul>
    </div>
  );
}

function ReportView({ report }: { report: ScanReport }) {
  return (
    <div className="space-y-4">
      <div className="flex items-center gap-2 text-success">
        <CheckCircle2 className="h-5 w-5" />
        <span className="font-medium">
          Import finished in {formatDuration(report.durationMs)}
        </span>
      </div>
      <div className="grid grid-cols-4 gap-3">
        <Stat label="Found" value={report.found} />
        <Stat label="Imported" value={report.added} />
        <Stat label="Already in library" value={report.skipped} />
        <Stat label="Failed" value={report.failed.length} tone="bad" />
      </div>
      {report.found === 0 && report.failed.length === 0 && (
        <p className="text-fg-dim">
          No supported audio files were found. Supported formats: MP3, FLAC, WAV, M4A, AAC, OGG
          and OPUS.
        </p>
      )}
      <IssueList title="Failed files" issues={report.failed} />
      <IssueList title="Imported with warnings" issues={report.warnings} />
    </div>
  );
}

function Picker({ disabled }: { disabled?: boolean }) {
  const { chooseFolders, chooseFiles } = useImportStore.getState();
  return (
    <div className="flex gap-3">
      <Button variant="primary" onClick={chooseFolders} disabled={disabled}>
        <FolderOpen className="h-4 w-4" />
        Select folders
      </Button>
      <Button onClick={chooseFiles} disabled={disabled}>
        <FileAudio className="h-4 w-4" />
        Select files
      </Button>
    </div>
  );
}

export function ImportDialog() {
  const { dialogOpen, status, progress, report, error } = useImportStore();
  const close = useImportStore((s) => s.closeDialog);

  if (!dialogOpen) return null;

  const running = status === "running";
  const percent = progress && progress.total > 0 ? (progress.processed / progress.total) * 100 : 0;

  return (
    <Modal label="Import music" className="import-modal" onClose={close} jumpThrough>
      {(dismiss) => <div className="import-modal-body">
        <div className="app-dialog-heading">
          <div>
            <h2>Import Music</h2>
            <p className="mt-1 text-fg-dim">
              Folders are scanned recursively. Files already in your library are skipped.
            </p>
          </div>
          <button
            type="button"
            data-initial-focus
            aria-label={running ? "Hide (import continues)" : "Close"}
            onClick={dismiss}
            className="app-icon-button"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {running && (
          <div className="space-y-3" role="status">
            <div className="flex items-center gap-2 text-fg-dim">
              <Loader2 className="h-4 w-4 animate-spin text-accent" />
              {progress
                ? `Importing ${progress.processed.toLocaleString()} of ${progress.total.toLocaleString()} files`
                : "Looking for audio files…"}
            </div>
            <div className="h-1.5 overflow-hidden rounded-full bg-app">
              <div
                className="h-full origin-left rounded-full bg-accent transition-transform duration-(--motion-feedback)"
                style={{ transform: `scaleX(${progress ? percent / 100 : 0.06})` }}
              />
            </div>
            {progress && (
              <div className="truncate text-xs text-fg-faint" title={progress.currentPath}>
                {progress.currentPath}
              </div>
            )}
            <p className="text-xs text-fg-faint">
              You can hide this window; the import keeps running.
            </p>
          </div>
        )}

        {status === "error" && (
          <div role="alert" className="space-y-2 rounded-control bg-danger/10 p-4">
            <div className="flex items-center gap-2 font-medium text-danger">
              <AlertTriangle className="h-4 w-4" />
              Import failed
            </div>
            <p className="break-words text-fg-dim" style={{ userSelect: "text" }}>
              {error}
            </p>
          </div>
        )}

        {status === "done" && report && <ReportView report={report} />}

        {!running && (
          <div className="flex items-center justify-between">
            <Picker />
            {status !== "idle" && (
              <Button variant="ghost" onClick={dismiss}>
                Done
              </Button>
            )}
          </div>
        )}
      </div>}
    </Modal>
  );
}
