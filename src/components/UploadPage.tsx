import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { baseName, fileStem, VIDEO_EXTENSIONS } from "../format";
import type { Task } from "../types";

type Props = {
  connected: boolean;
  folderPrefix: string;
  folderLabel: string;
  pendingPath: string | null;
  onPendingConsumed: () => void;
  onTaskAdd: (task: Task) => void;
  onTaskUpdate: (id: string, patch: Partial<Task>) => void;
  onUploaded: () => void;
};

export function UploadPage({
  connected,
  folderPrefix,
  folderLabel,
  pendingPath,
  onPendingConsumed,
  onTaskAdd,
  onTaskUpdate,
  onUploaded,
}: Props) {
  const [path, setPath] = useState<string | null>(null);
  const [title, setTitle] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // A file dropped anywhere in the window arrives here.
  useEffect(() => {
    if (pendingPath) {
      choose(pendingPath);
      onPendingConsumed();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingPath]);

  function choose(p: string) {
    setPath(p);
    setTitle(fileStem(p));
    setError("");
  }

  async function pick() {
    try {
      const picked = await open({
        multiple: false,
        filters: [{ name: "视频", extensions: VIDEO_EXTENSIONS }],
      });
      if (typeof picked === "string") choose(picked);
    } catch (e) {
      setError(String(e));
    }
  }

  async function upload() {
    if (!path || !title.trim() || busy) return;
    const id = crypto.randomUUID();
    const t = title.trim();
    setBusy(true);
    setError("");
    onTaskAdd({ id, title: `本地：${t}`, status: "uploading", percent: 100 });
    try {
      const url = await invoke<string>("upload_local", { id, path, folder: folderPrefix, title: t });
      onTaskUpdate(id, { status: "done", url });
      setPath(null);
      setTitle("");
      onUploaded();
    } catch (e) {
      onTaskUpdate(id, { status: "failed", message: String(e) });
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="page">
      <h1 className="page-title">上传本地视频</h1>
      <p className="page-sub">上传到当前文件夹：<strong>{folderLabel}</strong></p>

      <div
        className="dropzone"
        role="button"
        tabIndex={0}
        onClick={pick}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") pick();
        }}
      >
        {path ? (
          <span className="dropzone-file">{baseName(path)}</span>
        ) : (
          <span className="hint">把视频拖到窗口任意位置，或点击这里选择文件</span>
        )}
      </div>

      {error && <div className="banner error">{error}</div>}

      {path && (
        <section className="card">
          <label className="field">
            标题（会用于生成英文文件名，原始标题会被保存）
            <input value={title} onChange={(e) => setTitle(e.currentTarget.value)} placeholder="视频标题" />
          </label>
          <div className="actions">
            <button onClick={upload} disabled={!connected || !title.trim() || busy}>
              {busy ? "上传中…" : "上传"}
            </button>
          </div>
        </section>
      )}

      {!connected && <div className="hint">请先到“设置”页面完成连接。</div>}
    </div>
  );
}
