import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { LANGUAGES, baseName, fileStem, VIDEO_EXTENSIONS } from "../format";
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
  const [language, setLanguage] = useState("Unspecified");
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
        filters: [{ name: "Video", extensions: VIDEO_EXTENSIONS }],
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
    onTaskAdd({ id, title: `Local: ${t}`, status: "uploading", percent: 100 });
    try {
      const url = await invoke<string>("upload_local", { id, path, folder: folderPrefix, title: t, language });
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
      <h1 className="page-title">Upload local video</h1>
      <p className="page-sub">Upload to current folder: <strong>{folderLabel}</strong></p>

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
          <span className="hint">Drag a video anywhere in the window, or click here to choose a file</span>
        )}
      </div>

      {error && <div className="banner error">{error}</div>}

      {path && (
        <section className="card">
          <label className="field">
            Title
            <input value={title} onChange={(e) => setTitle(e.currentTarget.value)} placeholder="Video title" />
          </label>
          <label className="field">
            Language
            <select value={language} onChange={(e) => setLanguage(e.currentTarget.value)}>
              {LANGUAGES.map((l) => (
                <option key={l} value={l}>
                  {l}
                </option>
              ))}
            </select>
          </label>
          <div className="actions">
            <button onClick={upload} disabled={!connected || !title.trim() || busy}>
              {busy ? "Uploading…" : "Upload"}
            </button>
          </div>
        </section>
      )}

      {!connected && <div className="hint">Connect in Settings first.</div>}
    </div>
  );
}
