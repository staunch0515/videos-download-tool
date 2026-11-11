import { useEffect, useRef, useState } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import type { CSSProperties, PointerEvent as ReactPointerEvent } from "react";
import { LANGUAGES, formatBytes, formatDuration, formatTime } from "../format";
import type { VideoEntry } from "../types";

type Props = {
  video: VideoEntry | null;
  style?: CSSProperties;
  onDownload?: (video: VideoEntry) => void;
  onDelete?: (video: VideoEntry) => void;
  onChanged?: () => void;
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
  1: "Playback was aborted",
  2: "Network error while reading the video",
  3: "Video decoding failed",
  4: "Video format or address is not supported",
};

/**
 * Player strip under the tabs, always visible. The public link sits on top across the full width,
 * with the video (aspect ratio kept) and the info panel below, split by a draggable divider.
 */
export function PlayerPanel({ video, style, onDownload, onDelete, onChanged }: Props) {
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
  // Inline editing of the original title and language.
  const [editing, setEditing] = useState(false);
  const [draftTitle, setDraftTitle] = useState("");
  const [draftLang, setDraftLang] = useState("Unspecified");
  const [draftDescription, setDraftDescription] = useState("");
  const [busy, setBusy] = useState(false);
  const [saveErr, setSaveErr] = useState("");
  const [volume, setVolume] = useState(1);
  const [muted, setMuted] = useState(false);

  const videoKey = video?.key ?? null;
  // Leaving the edit mode when another video is selected.
  useEffect(() => {
    setEditing(false);
    setSaveErr("");
  }, [videoKey]);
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

  function startEdit() {
    if (!video) return;
    setDraftTitle(video.original_title ?? "");
    setDraftLang(video.language ?? "Unspecified");
    setDraftDescription(video.description ?? "");
    setSaveErr("");
    setEditing(true);
  }

  function cancelEdit() {
    setEditing(false);
    setSaveErr("");
  }

  async function saveEdit() {
    if (!video) return;
    setBusy(true);
    setSaveErr("");
    try {
      await invoke("r2_update_video", {
        key: video.key,
        originalTitle: draftTitle,
        language: draftLang,
        description: draftDescription,
      });
      setEditing(false);
      onChanged?.();
    } catch (e) {
      setSaveErr(String(e));
    } finally {
      setBusy(false);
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
      {video && (
        <div className="player-linkbar">
          {video.public_url && (
            <>
              <span className="info-label">Public link</span>
              <div className="link-group">
                <input readOnly value={video.public_url} onFocus={(e) => e.currentTarget.select()} />
                <button className="copy-btn" onClick={() => copy(video.public_url!)}>
                  {copied ? "Copied" : "Copy link"}
                </button>
              </div>
            </>
          )}
          {editing ? (
            <div className="act-row">
              <button className="act-btn" onClick={saveEdit} disabled={busy || !draftTitle.trim()}>
                {busy && <span className="spinner" aria-hidden="true" />}
                {busy ? "Saving…" : "Save"}
              </button>
              <button className="act-btn" onClick={cancelEdit} disabled={busy}>
                Cancel
              </button>
            </div>
          ) : (
            <div className="act-row">
              <button className="act-btn" onClick={startEdit}>
                Edit
              </button>
              <button className="act-btn" onClick={() => onDownload?.(video)}>
                Download
              </button>
              <button className="act-btn danger" onClick={() => onDelete?.(video)}>
                Delete
              </button>
            </div>
          )}
        </div>
      )}

      <div className="player-body">
        <div className="player-video">
          {!video && (
            <div className="player-empty">
              <div className="player-empty-icon">🎬</div>
              <div>Select a video in the list above</div>
            </div>
          )}
          {video && video.public_url && prep === "loading" && (
            <div className="player-error">Preparing video…</div>
          )}
          {video && video.public_url && prep === "error" && (
            <div className="player-error">Could not prepare video: {prepError}</div>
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
                  setMediaError(`${MEDIA_ERRORS[code] ?? "Playback failed"} (error code ${code})`);
                }}
                onLoadStart={() => setMediaError("")}
                onLoadedData={() => applyVolume(volume, muted)}
              />
              <div className="player-bar">
                <button className="pbtn" onClick={togglePlay} aria-label={playing ? "Pause" : "Play"}>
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
                  aria-label="Playback position"
                />
                <span className="ptime">{fmtTime(dur)}</span>
                <button className="pbtn" onClick={toggleMute} aria-label={muted ? "Unmute" : "Mute"}>
                  {muted || volume === 0 ? "Muted" : "Volume"}
                </button>
                <input
                  className="pvol"
                  type="range"
                  min={0}
                  max={1}
                  step={0.05}
                  value={muted ? 0 : volume}
                  onChange={(e) => changeVolume(Number(e.currentTarget.value))}
                  aria-label="Volume"
                />
              </div>
            </div>
          )}
          {video && video.public_url && mediaError && <div className="player-error">{mediaError}</div>}
          {video && !video.public_url && (
            <div className="player-empty">
              <div className="player-empty-icon">⚠️</div>
              <div>No public URL is set, so playback is unavailable. Add it in Settings.</div>
            </div>
          )}
        </div>

        <div className="splitter-v" onPointerDown={startInfoDrag} role="separator" aria-orientation="vertical" />

        <div className="player-info" style={{ width: infoW }}>
          {!video ? (
            <div className="hint">Select a video to see its details.</div>
          ) : (
            <>
              <div className="info-name">{video.name}</div>
              <table className={`info-table${busy ? " is-busy" : ""}`}>
                <tbody>
                  <tr>
                    <th>Title</th>
                    <td>
                      {editing ? (
                        <input
                          className="edit-input"
                          value={draftTitle}
                          onChange={(e) => setDraftTitle(e.currentTarget.value)}
                          aria-label="Title"
                          disabled={busy}
                        />
                      ) : (
                        video.original_title ?? "—"
                      )}
                    </td>
                  </tr>
                  <tr>
                    <th>Language</th>
                    <td>
                      {editing ? (
                        <select
                          className="edit-input"
                          value={draftLang}
                          onChange={(e) => setDraftLang(e.currentTarget.value)}
                          aria-label="Language"
                          disabled={busy}
                        >
                          {LANGUAGES.map((l) => (
                            <option key={l} value={l}>
                              {l}
                            </option>
                          ))}
                        </select>
                      ) : (
                        video.language ?? "—"
                      )}
                    </td>
                  </tr>
                  <tr>
                    <th>Orientation</th>
                    <td>{video.orientation ? (video.orientation === "portrait" ? "Portrait" : "Landscape") : "—"}</td>
                  </tr>
                  <tr>
                    <th>Uploader</th>
                    <td>{video.uploaded_by ?? "—"}</td>
                  </tr>
                  <tr>
                    <th>Uploaded</th>
                    <td>{formatTime(video.uploaded_at)}</td>
                  </tr>
                  <tr>
                    <th>Duration</th>
                    <td className="num">{formatDuration(video.duration)}</td>
                  </tr>
                  <tr>
                    <th>Size</th>
                    <td className="num">{formatBytes(video.size)}</td>
                  </tr>
                </tbody>
              </table>
              <div className={`desc-block${busy ? " is-busy" : ""}`}>
                <span className="desc-label">Description</span>
                {editing ? (
                  <textarea
                    className="edit-input edit-area"
                    value={draftDescription}
                    onChange={(e) => setDraftDescription(e.currentTarget.value)}
                    aria-label="Description"
                    disabled={busy}
                  />
                ) : (
                  <div className="desc-text">{video.description || "—"}</div>
                )}
              </div>
              {saveErr && <div className="banner error">{saveErr}</div>}
            </>
          )}
        </div>
      </div>
    </section>
  );
}
