import { invoke } from "@tauri-apps/api/core";
import type { Task } from "../types";

type Props = {
  tasks: Task[];
  onClearFinished: () => void;
};

export function TasksPage({ tasks, onClearFinished }: Props) {
  const finished = tasks.filter((t) => t.status === "done" || t.status === "failed" || t.status === "cancelled");

  async function cancel(id: string) {
    try {
      await invoke("cancel_download", { id });
    } catch {
      /* the task may already have finished */
    }
  }

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">任务</h1>
          <p className="page-sub">本次运行中的下载和上传。关闭应用后列表会清空。</p>
        </div>
        <button className="ghost" onClick={onClearFinished} disabled={finished.length === 0}>
          清除已完成
        </button>
      </div>

      {tasks.length === 0 && <div className="empty">还没有任务。</div>}

      <div className="task-list">
        {tasks.map((t) => (
          <div key={t.id} className={`task ${t.status}`}>
            <div className="task-head">
              <span className="task-title">{t.title}</span>
              <span className="task-state">
                {t.status === "downloading" && `下载 ${t.percent.toFixed(1)}%`}
                {t.status === "uploading" && "上传中…"}
                {t.status === "done" && "已上传"}
                {t.status === "failed" && "失败"}
                {t.status === "cancelled" && "已取消"}
              </span>
            </div>

            {t.status === "downloading" && (
              <>
                <div className="bar">
                  <div className="fill" style={{ width: `${t.percent}%` }} />
                </div>
                <div className="task-foot">
                  <span>{[t.speed, t.eta && `剩余 ${t.eta}`].filter(Boolean).join(" · ")}</span>
                  <button className="small" onClick={() => cancel(t.id)}>
                    取消
                  </button>
                </div>
              </>
            )}

            {t.status === "uploading" && (
              <div className="bar">
                <div className="fill indeterminate" />
              </div>
            )}

            {t.status === "done" && t.url && (
              <div className="task-foot">
                <span className="path">{t.url}</span>
                <button className="small" onClick={() => navigator.clipboard.writeText(t.url!)}>
                  复制链接
                </button>
              </div>
            )}

            {t.status === "failed" && <div className="task-msg">{t.message}</div>}
          </div>
        ))}
      </div>
    </div>
  );
}
