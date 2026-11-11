import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { LANGUAGES, formatDuration } from "../format";
import type { Task, VideoInfo } from "../types";

type Props = {
  connected: boolean;
  folderLabel: string;
  tasks: Task[];
  onTaskAdd: (task: Task) => void;
};

export function DownloadPage({ connected, folderLabel, tasks, onTaskAdd }: Props) {
  const [url, setUrl] = useState("");
  const [info, setInfo] = useState<VideoInfo | null>(null);
  const [fetchedUrl, setFetchedUrl] = useState("");
  const [selected, setSelected] = useState("");
  const [language, setLanguage] = useState("Unspecified");
  const [loading, setLoading] = useState(false);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState("");

  // A link is busy while a task for it is still downloading or uploading.
  const busy = tasks.some(
    (t) => t.source === fetchedUrl && (t.status === "downloading" || t.status === "uploading"),
  );

  async function fetchInfo() {
    const trimmed = url.trim();
    if (!trimmed) return;
    setError("");
    setInfo(null);
    setLoading(true);
    try {
      const data = await invoke<VideoInfo>("fetch_info", { url: trimmed });
      setInfo(data);
      setFetchedUrl(trimmed);
      setSelected(data.qualities[0]?.selector ?? "");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }

  async function startDownload() {
    if (!info || !selected || starting || busy) return;
    setStarting(true);
    const id = crypto.randomUUID();
    const quality = info.qualities.find((q) => q.selector === selected);
    onTaskAdd({
      id,
      title: `${info.title}${quality ? ` (${quality.label})` : ""}`,
      source: fetchedUrl,
      status: "downloading",
      percent: 0,
    });
    try {
      await invoke("start_download", {
        id,
        url: fetchedUrl,
        formatSelector: selected,
        folder: folderLabel === "root" ? "" : folderLabel,
        title: info.title,
        videoId: info.id,
        duration: info.duration,
        language,
      });
    } catch (e) {
      onTaskAdd({ id: `${id}-err`, title: info.title, status: "failed", percent: 0, message: String(e) });
    } finally {
      setStarting(false);
    }
  }

  return (
    <div className="page">
      <h1 className="page-title">Download link</h1>
      <p className="page-sub">Downloads are uploaded to the current folder: <strong>{folderLabel}</strong></p>

      <form
        className="url-row"
        onSubmit={(e) => {
          e.preventDefault();
          fetchInfo();
        }}
      >
        <input
          className="grow"
          value={url}
          onChange={(e) => setUrl(e.currentTarget.value)}
          placeholder="Paste a video link, e.g. https://www.youtube.com/watch?v=..."
          disabled={loading}
        />
        <button type="submit" disabled={loading || !url.trim()}>
          {loading ? "Resolving…" : "Resolve"}
        </button>
      </form>

      {error && <div className="banner error">{error}</div>}

      {info && (
        <section className="card info-card">
          <div className="info">
            {info.thumbnail && <img src={info.thumbnail} alt="" className="thumb" />}
            <div className="meta">
              <div className="title">{info.title}</div>
              <div className="sub">
                {[info.uploader, formatDuration(info.duration)].filter(Boolean).join(" · ")}
              </div>
            </div>
          </div>
          <div className="download-row">
            <label>
              Language
              <select value={language} onChange={(e) => setLanguage(e.currentTarget.value)}>
                {LANGUAGES.map((l) => (
                  <option key={l} value={l}>
                    {l}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Quality
              <select value={selected} onChange={(e) => setSelected(e.currentTarget.value)}>
                {info.qualities.map((q) => (
                  <option key={q.selector} value={q.selector}>
                    {q.label}
                  </option>
                ))}
              </select>
            </label>
            <button onClick={startDownload} disabled={!selected || !connected || starting || busy}>
              {busy ? "Downloading…" : "Download and upload"}
            </button>
          </div>
          {!connected && <div className="hint">Connect in Settings first.</div>}
        </section>
      )}
    </div>
  );
}
