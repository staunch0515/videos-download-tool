import type { CSSProperties } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Task } from "../types";

type Props = {
  tasks: Task[];
  onClearFinished: () => void;
  style?: CSSProperties;
};

/** Full-width task strip at the bottom of the window. */
export function TaskBar({ tasks, onClearFinished, style }: Props) {
  const finished = tasks.some((t) => t.status === "done" || t.status === "failed" || t.status === "cancelled");

  async function cancel(id: string) {
    try {
      await invoke("cancel_download", { id });
    } catch {
      /* the task may already have finished */
    }
  }

  return (
    <section className="task-bar" style={style}>
      <div className="task-head">
        <span className="task-title">📋 Tasks</span>
        <button className="task-clear" onClick={onClearFinished} disabled={!finished}>
          Clear finished
        </button>
      </div>

      <div className="task-list">
        {tasks.length === 0 && <div className="hint task-empty">No tasks yet. Downloads and uploads appear here.</div>}

        {tasks.map((t) => (
          <div key={t.id} className={`task-item ${t.status}`}>
            <div className="task-text">
              <div className="task-name">{t.title}</div>
              {t.status === "done" && t.url && <div className="task-link">{t.url}</div>}
              {t.status === "downloading" && (
                <div className="task-link">
                  {t.percent.toFixed(1)}%{t.speed ? ` · ${t.speed}` : ""}{t.eta ? ` · ${t.eta} left` : ""}
                </div>
              )}
              {t.status === "failed" && <div className="task-err">{t.message}</div>}
            </div>

            <div className="task-side">
              <span className="task-status">{statusLabel(t.status)}</span>
              {t.status === "downloading" && (
                <button className="small" onClick={() => cancel(t.id)}>
                  Cancel
                </button>
              )}
              {t.status === "done" && t.url && (
                <button className="small" onClick={() => navigator.clipboard.writeText(t.url!)}>
                  Copy link
                </button>
              )}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}

function statusLabel(status: Task["status"]): string {
  switch (status) {
    case "downloading":
      return "⏳ Downloading";
    case "uploading":
      return "⏳ Uploading";
    case "done":
      return "✅ Uploaded";
    case "failed":
      return "❌ Failed";
    case "cancelled":
      return "Cancelled";
  }
}
