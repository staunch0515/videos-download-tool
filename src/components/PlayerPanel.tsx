import { useEffect, useRef, useState } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import type { CSSProperties, PointerEvent as ReactPointerEvent } from "react";
import { formatBytes, formatDuration, formatTime } from "../format";
import type { VideoEntry } from "../types";

type Props = {
  video: VideoEntry | null;
  style?: CSSProperties;
  onDownload?: (video: VideoEntry) => void;
  onDelete?: (video: VideoEntry) => void;
};

const INFO_KEY = "info-w.v1";
const INFO_MIN = 220;
const INFO_MAX = 800;

function loadInfoWidth(): number {
  try {
    const n = Number(localStorage.getItem(INFO_KEY));
    if (Number.isFinite(n) && n > 0) return Math.min(INFO_MAX, Math.max(INFO_MIN, n));
  } catch {
    /* storage unavailable */
  }
  return 320;
}

function fmtTime(sec: number): string {
  const t = Math.max(0, Math.floor(sec));
  const m = Math.floor(t / 60);
  const r = String(t % 60).padStart(2, "0");
  return `${m}:${r}`;
}

const MEDIA_ERRORS: Record<number, string> = {
  1: "播放被中止",
  2: "网络错误，无法读取视频",
  3: "视频解码失败",
  4: "视频格式或地址不被支持",
};

/**
 * Player strip under the tabs, always visible. The public link sits on top across the full width,
 * with the video (aspect ratio kept) and the info panel below, split by a draggable divider.
 */
export function PlayerPanel({ video, style, onDownload, onDelete }: Props) {
  const [copied, setCopied] = useState(false);
  const [infoW, setInfoW] = useState<number>(loadInfoWidth);
  const [mediaError, setMediaError] = useState("");
  // Remote URLs fail in the webview (error 4), so the video is first cached locally and played from there.
  const [src, setSrc] = useState<string | null>(null);
  const [prep, setPrep] = useState<"idle" | "loading" | "error">("idle");
  const [prepError, setPrepError] = useState("");
  // Custom control bar: the native controls draw a dark overlay over the picture.
  const videoRef = useRef<HTMLVideoElement>(null);
  const [playing, setPlaying] = useState(false);
  const [cur, setCur] = useState(0);
  const [dur, setDur] = useState(0);
  const [volume, setVolume] = useState(1);
  const [muted, setMuted] = useState(false);

  const videoKey = video?.key ?? null;
  const hasUrl = !!video?.public_url;
  useEffect(() => {
    setSrc(null);
    setMediaError("");
    setPrepError("");
    if (!videoKey || !hasUrl) {
      setPrep("idle");
      return;
    }
    let cancelled = false;
    setPrep("loading");
    invoke<string>("prepare_playback", { key: videoKey })
      .then((path) => {
        if (cancelled) return;
        setSrc(convertFileSrc(path));
        setPrep("idle");
      })
      .catch((e) => {
        if (cancelled) return;
        setPrepError(String(e));
        setPrep("error");
      });
    return () => {
      cancelled = true;
    };
  }, [videoKey, hasUrl]);

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      /* clipboard unavailable */
    }
  }

  function togglePlay() {
    const v = videoRef.current;
    if (!v) return;
    if (v.paused) v.play().catch(() => {});
    else v.pause();
  }

  function applyVolume(v: number, mute: boolean) {
    const el = videoRef.current;
    if (el) {
      el.volume = v;
      el.muted = mute;
    }
  }

  function changeVolume(v: number) {
    setVolume(v);
    setMuted(v === 0);
    applyVolume(v, v === 0);
  }

  function toggleMute() {
    const next = !muted;
    setMuted(next);
    applyVolume(volume, next);
  }

  function seek(value: number) {
    const v = videoRef.current;
    if (v) v.currentTime = value;
    setCur(value);
  }

  function startInfoDrag(e: ReactPointerEvent<HTMLDivElement>) {
    e.preventDefault();
    const startX = e.clientX;
    const start = infoW;
    let latest = start;
    document.body.classList.add("resizing");
    const move = (ev: PointerEvent) => {
      latest = Math.min(INFO_MAX, Math.max(INFO_MIN, start - (ev.clientX - startX)));
      setInfoW(latest);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing");
      try {
        localStorage.setItem(INFO_KEY, String(latest));
      } catch {
        /* storage unavailable */
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  return (
    <section className="player-wrap" style={style}>
      {video && video.public_url && (
        <div className="player-linkbar">
          <span className="info-label">公开链接</span>
          <input readOnly value={video.public_url} onFocus={(e) => e.currentTarget.select()} />
          <button className="small" onClick={() => copy(video.public_url!)}>
            {copied ? "已复制" : "复制链接"}
          </button>
        </div>
      )}

      <div className="player-body">
        <div className="player-video">
          {!video && (
            <div className="player-empty">
              <div className="player-empty-icon">🎬</div>
              <div>请在上方列表中点击一个视频文件</div>
            </div>
          )}
          {video && video.public_url && prep === "loading" && (
            <div className="player-error">正在准备视频…</div>
          )}
          {video && video.public_url && prep === "error" && (
            <div className="player-error">准备视频失败：{prepError}</div>
          )}
          {video && video.public_url && prep === "idle" && src && !mediaError && (
            <div className={`player-stage${playing ? " playing" : ""}`}>
              <video
                key={video.key}
                ref={videoRef}
                className="player-el"
                preload="auto"
                playsInline
                autoPlay
                src={src}
                onClick={togglePlay}
                onPlay={() => setPlaying(true)}
                onPause={() => setPlaying(false)}
                onEnded={() => setPlaying(false)}
                onTimeUpdate={(e) => setCur(e.currentTarget.currentTime)}
                onLoadedMetadata={(e) => setDur(e.currentTarget.duration || 0)}
                onCanPlay={(e) => {
                  // Autoplay can be refused by the webview; the play button is the fallback.
                  e.currentTarget.play().catch(() => {});
                }}
                onError={(e) => {
                  const code = e.currentTarget.error?.code ?? 0;
                  setMediaError(`${MEDIA_ERRORS[code] ?? "无法播放"}（错误码 ${code}）`);
                }}
                onLoadStart={() => setMediaError("")}
                onLoadedData={() => applyVolume(volume, muted)}
              />
              <div className="player-bar">
                <button className="pbtn" onClick={togglePlay} aria-label={playing ? "暂停" : "播放"}>
                  {playing ? "❚❚" : "▶"}
                </button>
                <span className="ptime">{fmtTime(cur)}</span>
                <input
                  className="pseek"
                  type="range"
                  min={0}
                  max={dur || 0}
                  step="0.1"
                  value={Math.min(cur, dur || cur)}
                  onChange={(e) => seek(Number(e.currentTarget.value))}
                  aria-label="播放进度"
                />
                <span className="ptime">{fmtTime(dur)}</span>
                <button className="pbtn" onClick={toggleMute} aria-label={muted ? "取消静音" : "静音"}>
                  {muted || volume === 0 ? "静音" : "声音"}
                </button>
                <input
                  className="pvol"
                  type="range"
                  min={0}
                  max={1}
                  step={0.05}
                  value={muted ? 0 : volume}
                  onChange={(e) => changeVolume(Number(e.currentTarget.value))}
                  aria-label="音量"
                />
              </div>
            </div>
          )}
          {video && video.public_url && mediaError && <div className="player-error">{mediaError}</div>}
          {video && !video.public_url && (
            <div className="player-empty">
              <div className="player-empty-icon">⚠️</div>
              <div>未设置公开访问地址，无法播放。请在设置里填写。</div>
            </div>
          )}
        </div>

        <div className="splitter-v" onPointerDown={startInfoDrag} role="separator" aria-orientation="vertical" />

        <div className="player-info" style={{ width: infoW }}>
          {!video ? (
            <div className="hint">选中视频后，这里显示文件信息。</div>
          ) : (
            <>
              <div className="info-name">{video.name}</div>
              <table className="info-table">
                <tbody>
                  <tr>
                    <th>原始标题</th>
                    <td>{video.original_title ?? "—"}</td>
                  </tr>
                  <tr>
                    <th>上传者</th>
                    <td>{video.uploaded_by ?? "—"}</td>
                  </tr>
                  <tr>
                    <th>上传时间</th>
                    <td>{formatTime(video.uploaded_at)}</td>
                  </tr>
                  <tr>
                    <th>时长</th>
                    <td className="num">{formatDuration(video.duration)}</td>
                  </tr>
                  <tr>
                    <th>大小</th>
                    <td className="num">{formatBytes(video.size)}</td>
                  </tr>
                </tbody>
              </table>
              <div className="info-actions">
                <button className="small" onClick={() => onDownload?.(video)}>
                  下载
                </button>
                <button className="small danger" onClick={() => onDelete?.(video)}>
                  删除
                </button>
              </div>
            </>
          )}
        </div>
      </div>
    </section>
  );
}
