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
        <span className="task-title">📋 任务</span>
        <button className="task-clear" onClick={onClearFinished} disabled={!finished}>
          清除已完成
        </button>
      </div>

      <div className="task-list">
        {tasks.length === 0 && <div className="hint task-empty">还没有任务。下载链接或上传本地视频后会显示在这里。</div>}

        {tasks.map((t) => (
          <div key={t.id} className={`task-item ${t.status}`}>
            <div className="task-text">
              <div className="task-name">{t.title}</div>
              {t.status === "done" && t.url && <div className="task-link">{t.url}</div>}
              {t.status === "downloading" && (
                <div className="task-link">
                  {t.percent.toFixed(1)}%{t.speed ? ` · ${t.speed}` : ""}{t.eta ? ` · 剩余 ${t.eta}` : ""}
                </div>
              )}
              {t.status === "failed" && <div className="task-err">{t.message}</div>}
            </div>

            <div className="task-side">
              <span className="task-status">{statusLabel(t.status)}</span>
              {t.status === "downloading" && (
                <button className="small" onClick={() => cancel(t.id)}>
                  取消
                </button>
              )}
              {t.status === "done" && t.url && (
                <button className="small" onClick={() => navigator.clipboard.writeText(t.url!)}>
                  复制链接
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
      return "⏳ 下载中";
    case "uploading":
      return "⏳ 上传中";
    case "done":
      return "✅ 已上传";
    case "failed":
      return "❌ 失败";
    case "cancelled":
      return "已取消";
  }
}
