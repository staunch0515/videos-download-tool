import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { formatDuration } from "../format";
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
      title: `${info.title}${quality ? `（${quality.label}）` : ""}`,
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
      });
    } catch (e) {
      onTaskAdd({ id: `${id}-err`, title: info.title, status: "failed", percent: 0, message: String(e) });
    } finally {
      setStarting(false);
    }
  }

  return (
    <div className="page">
      <h1 className="page-title">下载链接</h1>
      <p className="page-sub">下载后会上传到当前文件夹：<strong>{folderLabel}</strong></p>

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
          placeholder="粘贴视频链接，例如 https://www.youtube.com/watch?v=..."
          disabled={loading}
        />
        <button type="submit" disabled={loading || !url.trim()}>
          {loading ? "解析中…" : "解析"}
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
              画质
              <select value={selected} onChange={(e) => setSelected(e.currentTarget.value)}>
                {info.qualities.map((q) => (
                  <option key={q.selector} value={q.selector}>
                    {q.label}
                  </option>
                ))}
              </select>
            </label>
            <button onClick={startDownload} disabled={!selected || !connected || starting || busy}>
              {busy ? "下载中…" : "下载并上传"}
            </button>
          </div>
          {!connected && <div className="hint">请先到“设置”页面完成连接。</div>}
        </section>
      )}
    </div>
  );
}
